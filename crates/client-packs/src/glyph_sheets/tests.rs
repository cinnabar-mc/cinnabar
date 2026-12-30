use std::io::Write;

use resource_pack::LayeredPackView;

use super::{
    BitmapFace, FaceCompile, Faces, GlyphJob, SessionGlyphSheets, SheetCells,
    compile_session_glyphs,
};
use std::sync::Arc;

/// Holds detached decodes of chosen stacks before their first sheet.
pub(crate) mod gate {
    use resource_pack::StackFingerprint;
    use std::sync::{Condvar, Mutex, PoisonError};

    static HELD: Mutex<Vec<StackFingerprint>> = Mutex::new(Vec::new());
    static RELEASED: Condvar = Condvar::new();

    /// Releases the held stack's decode when dropped, so a failed test leaves no thread waiting.
    pub(crate) struct Hold(StackFingerprint);

    /// Keeps `stack`'s next decode from reading until the returned hold drops.
    pub(crate) fn hold(stack: &StackFingerprint) -> Hold {
        HELD.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(stack.clone());
        Hold(stack.clone())
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            HELD.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|held| *held != self.0);
            RELEASED.notify_all();
        }
    }

    /// Blocks a decode thread while its stack is held.
    pub(crate) fn wait(stack: &StackFingerprint) {
        let held = HELD.lock().unwrap_or_else(PoisonError::into_inner);
        drop(
            RELEASED
                .wait_while(held, |held| held.contains(stack))
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

/// An unstarted decode of `view`'s fonts and the pending set it publishes.
fn job(view: &LayeredPackView) -> Option<(Arc<SessionGlyphSheets>, GlyphJob)> {
    let faces = FaceCompile::plan(view)?;
    let (sheets, publication) = SessionGlyphSheets::pending();
    let publication = Some(publication);
    Some((sheets, GlyphJob { faces, publication }))
}

/// The faces `view`'s decode would pack.
fn compile_faces(view: &LayeredPackView) -> Option<Faces> {
    let mut faces = FaceCompile::plan(view)?;
    while !faces.step() {}
    faces.finish()
}

fn sheet_png(cell: u32, opaque_cell: u32) -> Vec<u8> {
    let side = cell * 16;
    let image = image::RgbaImage::from_fn(side, side, |x, y| {
        let index = (y / cell) * 16 + x / cell;
        image::Rgba([255, 255, 255, if index == opaque_cell { 255 } else { 0 }])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

/// Position-coloured pixels, opaque only in `opaque_cell` and outside the whole-pixel grid.
fn uneven_sheet_png([width, height]: [u32; 2], opaque_cell: u32) -> Vec<u8> {
    let (cell_w, cell_h) = (width / 16, height / 16);
    let image = image::RgbaImage::from_fn(width, height, |x, y| {
        let (column, row) = (x / cell_w, y / cell_h);
        let opaque = column >= 16 || row >= 16 || row * 16 + column == opaque_cell;
        image::Rgba([x as u8, y as u8, 7, if opaque { 255 } else { 0 }])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    bytes.into_inner()
}

fn archive(id: u8, files: &[(&str, Vec<u8>)]) -> protocol::ResourcePackArchive {
    let id = format!("00000000-0000-0000-0000-{id:012}");
    let manifest = format!(
        r#"{{"format_version":2,"header":{{"uuid":"{id}","version":[1,0,0]}},"modules":[{{"type":"resources"}}]}}"#
    );
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (path, bytes) in std::iter::once(("manifest.json", manifest.into_bytes()))
        .chain(files.iter().map(|(path, bytes)| (*path, bytes.clone())))
    {
        writer
            .start_file(path, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(&bytes).unwrap();
    }
    protocol::ResourcePackArchive::unencrypted(
        id.parse().unwrap(),
        "1.0.0".into(),
        String::new(),
        writer.finish().unwrap().into_inner(),
    )
}

fn view(archives: Vec<protocol::ResourcePackArchive>) -> LayeredPackView {
    LayeredPackView::new(resource_pack::validate_handoff(
        protocol::ResourcePackHandoff::from_archives(archives),
    ))
}

#[test]
fn a_stack_without_glyph_sheets_yields_none() {
    assert!(compile_faces(&view(vec![archive(1, &[])])).is_none());
}

/// Whether a reload from `before` to `after` compiles the glyphs again.
fn glyphs_change(before: &[(&str, Vec<u8>)], after: &[(&str, Vec<u8>)]) -> bool {
    use pack_runtime::reload_diff::{Changes, Dependencies, Subscriber, compile};
    let [before, after] = [before, after].map(|files| view(vec![archive(1, files)]).shared_stack());
    let mut dependencies = Dependencies::new();
    drop(compile(
        Subscriber::Glyphs,
        &before,
        &mut dependencies,
        compile_session_glyphs,
    ));
    let admission = resource_pack::PackAdmission::Validated(before);
    Changes::between(&after, Some((&admission, &dependencies))).glyphs
}

/// The decode reads after its compile returned, so a reload must still see every file it used.
#[test]
fn a_reload_notices_every_font_file_the_detached_decode_reads() {
    let metadata = br#"{"version":1,"fonts":[{"font_format":"bitmap","font_name":"icons","ascii_font_file":"icons/letters","unicode_file_prefix":"icons/page_"},{"font_format":"ttf","font_name":"outline","font_file":"type/face"}]}"#;
    let paths = [
        "font/glyph_E1.png",
        "texts/en_US/font/glyph_E2.png",
        "icons/letters.png",
        "texts/en_US/icons/letters.png",
        "icons/page_E3.png",
        "Icons/Page_e4.png",
        "type/face.ttf",
    ];
    let files = |edited: Option<&str>, unrelated: &str| {
        let mut files = vec![
            ("font/font_metadata.json", metadata.to_vec()),
            ("textures/stone.png", unrelated.as_bytes().to_vec()),
        ];
        files.extend(paths.map(|path| {
            let bytes: &[u8] = if edited == Some(path) { b"new" } else { b"old" };
            (path, bytes.to_vec())
        }));
        files
    };
    let before = files(None, "old");
    for path in paths {
        assert!(glyphs_change(&before, &files(Some(path), "old")), "{path}");
    }
    assert!(!glyphs_change(&before, &files(None, "new")));
}

/// Pack reads ignore case, so a font folder in another case is found and tracked too.
#[test]
fn a_font_folder_in_another_case_still_supplies_glyphs() {
    let files = [("Font/glyph_E1.png", sheet_png(8, 2))];
    assert!(glyphs_change(&[], &files));
    let faces = compile_faces(&view(vec![archive(1, &files)])).expect("sheets");
    let cell = faces.cells.iter().find(|cell| cell.codepoint == '\u{e102}');
    assert_eq!(cell.unwrap().size, [8, 8]);
}

/// A decode nothing waits for stops at the next sheet instead of finishing the stack.
#[test]
fn a_decode_stops_between_sheets_once_its_set_is_dropped() {
    let view = view(vec![archive(
        1,
        &[
            ("font/default8.png", sheet_png(8, u32::from('A'))),
            ("font/glyph_E1.png", sheet_png(8, 2)),
        ],
    )]);
    let (sheets, mut job) = job(&view).unwrap();
    assert!(!job.step(), "one sheet does not finish the stack");
    assert!(!sheets.is_ready());
    drop(sheets);
    assert!(job.step());
    assert!(!job.faces.faces.is_empty(), "the other faces were skipped");
}

/// A decode that dies part way leaves the built-in emoticons, so world entry never waits on it.
#[test]
fn a_decode_dropped_part_way_still_becomes_ready() {
    let view = view(vec![archive(1, &[("font/glyph_E1.png", sheet_png(8, 2))])]);
    let (sheets, mut job) = job(&view).unwrap();
    assert!(!job.step());
    drop(job);
    assert!(sheets.is_ready());
    assert_eq!(
        sheets.glyphs().len(),
        SessionGlyphSheets::builtin().glyphs().len()
    );
}

/// Packs that leave out the emoticon page keep the built-in emoticons beneath their own pages;
/// a pack's own emoticon page replaces the built-in one wholesale, as vanilla's would.
#[test]
fn the_builtin_emoticon_page_sits_below_pack_pages() {
    let a = assets::emoticons::EmoticonList::builtin()
        .get("xbox_face_button_down")
        .unwrap();
    let cell = |sheets: &Faces, codepoint: char| {
        sheets
            .cells
            .iter()
            .find(|cell| cell.codepoint == codepoint)
            .map(|cell| cell.size)
    };
    let other_page = compile_faces(&view(vec![archive(
        1,
        &[("font/glyph_E1.png", sheet_png(8, 2))],
    )]))
    .expect("sheets");
    assert_eq!(cell(&other_page, '\u{e102}'), Some([8, 8]));
    let builtin = assets::emoticons::builtin_emoticon_cells();
    let drawn = builtin.iter().find(|cell| cell.codepoint == a).unwrap();
    assert_eq!(cell(&other_page, a), Some(drawn.size));

    let own_page = compile_faces(&view(vec![archive(
        1,
        &[("font/glyph_E0.png", sheet_png(8, 3))],
    )]))
    .expect("sheets");
    assert_eq!(cell(&own_page, a), Some([0, 0]));
    assert_eq!(cell(&own_page, '\u{e003}'), Some([8, 8]));
}

// The first server pack replaces a sheet wholesale; missing sheets use lower packs.
#[test]
fn the_first_server_pack_wins_per_sheet() {
    let sheets = compile_faces(&view(vec![
        archive(2, &[("font/glyph_E0.png", sheet_png(16, 3))]),
        archive(
            1,
            &[
                ("font/glyph_E0.png", sheet_png(8, 1)),
                ("font/glyph_E1.png", sheet_png(8, 2)),
            ],
        ),
    ]))
    .expect("sheets");
    let cell = |c: char| {
        sheets
            .cells
            .iter()
            .find(|cell| cell.codepoint == c)
            .unwrap()
    };
    if std::env::var_os("CINNABAR_FORM_SNAPSHOT_DIR").is_some() {
        let mut player = player_state::PlayerState::new(1);
        let mut runtime = client_ui::test_support::pack_harness::action_form(
            &mut player,
            "",
            &["\u{e001}", "\u{e003}", "\u{e102}"],
        );
        let Faces { cells, named } = sheets.clone();
        runtime.set_session_glyphs(Some(std::sync::Arc::new(SessionGlyphSheets::with_named(
            cells, named,
        ))));
        let mut presentation = client_ui::test_support::mini_engine_presentation();
        let input = presentation
            .build(
                &player,
                &runtime,
                0,
                [640, 360],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
        client_ui::test_support::write_snapshot(&input, "server-pack-glyph-priority");
    }
    assert_eq!(sheets.cells.len(), 512);
    // E0 comes from the top pack (16 px cells, cell 3 opaque); E1 falls through to the lower one.
    assert_eq!(cell('\u{e003}').size, [16, 16]);
    assert_eq!(cell('\u{e002}').size, [0, 0]);
    assert_eq!(cell('\u{e102}').size, [8, 8]);
}

// Local-only: set CINNABAR_SERVER_PACK to a cached server `.mcpack` to check its sheets decode and pack.
#[test]
fn a_real_server_pack_decodes_and_packs() {
    let Some(view) = crate::local_pack::local_pack_view("CINNABAR_SERVER_PACK") else {
        eprintln!(
            "skipping a_real_server_pack_decodes_and_packs: fixture unavailable; requires CINNABAR_SERVER_PACK naming an offline pack with glyph sheets"
        );
        return;
    };
    let Some(sheets) = compile_faces(&view) else {
        eprintln!("no glyph sheets");
        eprintln!(
            "skipping a_real_server_pack_decodes_and_packs: fixture unavailable; requires CINNABAR_SERVER_PACK naming an offline pack with glyph sheets"
        );
        return;
    };
    let atlas = assets::pack_cells(&sheets.cells, 0, 256, 8);
    assert!(!atlas.glyphs.is_empty());
    eprintln!(
        "{} cells, {} glyphs, {} pages",
        sheets.cells.len(),
        atlas.glyphs.len(),
        atlas.pages.len()
    );
}

#[test]
fn default8_maps_ascii_keeps_unicode_and_restores_the_lower_sheet() {
    let lower = || archive(1, &[("font/default8.png", sheet_png(8, u32::from('A')))]);
    let upper = archive(
        2,
        &[
            ("font/default8.png", sheet_png(16, u32::from('B'))),
            ("font/glyph_00.png", sheet_png(8, u32::from('é'))),
        ],
    );
    let applied = compile_faces(&view(vec![upper, lower()])).unwrap();
    let glyph = |codepoint| {
        applied
            .cells
            .iter()
            .find(|cell| cell.codepoint == codepoint)
            .unwrap()
    };
    assert_eq!(glyph('A').size, [0, 0]);
    assert_eq!(glyph('B').size, [16, 16]);
    assert_eq!(
        glyph('é').size,
        [0, 0],
        "extended characters use default8 when its mapping includes them"
    );
    assert_eq!(
        applied
            .cells
            .iter()
            .filter(|cell| cell.codepoint == 'B')
            .count(),
        1
    );
    assert_eq!(
        glyph(' ').advance_64,
        (assets::texel_size_64(0, 1) / 2) as i16
    );
    let restored = compile_faces(&view(vec![lower()])).unwrap();
    // The default8 cells, plus the built-in emoticon page that no pack replaced.
    assert_eq!(
        restored.cells.len(),
        256 + assets::emoticons::builtin_emoticon_cells().len()
    );
    assert_eq!(
        restored
            .cells
            .iter()
            .find(|cell| cell.codepoint == 'A')
            .unwrap()
            .size,
        [8, 8]
    );
}

#[test]
fn default8_keeps_leading_padding_in_advance_and_falls_through_bad_images() {
    let image = image::RgbaImage::from_fn(128, 128, |x, y| {
        let cell = (y / 8) * 16 + x / 8;
        let opaque =
            cell == u32::from('A') && (2..5).contains(&(x % 8)) && (1..7).contains(&(y % 8));
        image::Rgba([240, 120, 60, if opaque { 255 } else { 0 }])
    });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
    let applied = compile_faces(&view(vec![
        archive(2, &[("font/default8.png", b"malformed png".to_vec())]),
        archive(1, &[("font/default8.png", bytes.into_inner())]),
    ]))
    .unwrap();
    let glyph = applied
        .cells
        .iter()
        .find(|cell| cell.codepoint == 'A')
        .unwrap();
    let texel = assets::texel_size_64(0, 8);
    assert_eq!(glyph.size, [3, 6]);
    assert_eq!(glyph.bearing[0], (2 * texel / 64) as i16);
    assert_eq!(glyph.advance_64, (6 * texel) as i16);
    assert!(
        glyph
            .rgba8
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [240, 120, 60, 255])
    );
}

/// Sheets whose sides are not multiples of 16 draw, both as Unicode pages and as `default8`.
#[test]
fn uneven_sheets_keep_their_glyphs() {
    for (size, cell_h) in [([260, 260], 16), ([260, 132], 8)] {
        let sheets = compile_faces(&view(vec![archive(
            1,
            &[
                ("font/default8.png", uneven_sheet_png(size, u32::from('A'))),
                ("font/glyph_E1.png", uneven_sheet_png(size, 0x41)),
            ],
        )]))
        .expect("sheets");
        // Cell 0x41 is column 1 of row 4.
        let expected: Vec<u8> = (4 * cell_h..5 * cell_h)
            .flat_map(|y| (16..32).flat_map(move |x| [x as u8, y as u8, 7, 255]))
            .collect();
        for (drawn, blank) in [('A', 'B'), ('\u{e141}', '\u{e142}')] {
            let cell = |codepoint: char| {
                sheets
                    .cells
                    .iter()
                    .find(|cell| cell.codepoint == codepoint)
                    .unwrap()
            };
            assert_eq!(cell(drawn).size, [16, cell_h]);
            assert_eq!(*cell(drawn).rgba8, *expected);
            assert_eq!(cell(blank).size, [0, 0]);
        }
    }
}

/// A sheet with less than a pixel per cell falls through to the next valid layer.
#[test]
fn sheets_smaller_than_the_grid_fall_through() {
    for (width, height) in [(15, 16), (16, 15)] {
        let mut small = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(width, height, image::Rgba([255; 4]))
            .write_to(&mut small, image::ImageFormat::Png)
            .unwrap();
        let sheets = compile_faces(&view(vec![
            archive(2, &[("font/glyph_E1.png", small.into_inner())]),
            archive(1, &[("font/glyph_E1.png", sheet_png(8, 2))]),
        ]))
        .expect("sheets");
        let cell = sheets
            .cells
            .iter()
            .find(|cell| cell.codepoint == '\u{e102}')
            .unwrap();
        assert_eq!(cell.size, [8, 8]);
    }
}

#[test]
fn extended_mapping_named_bitmap_and_locale_overrides_are_kept_separate() {
    let metadata = br#"{"version":1,"fonts":[{"font_format":"bitmap","font_name":"custom","ascii_font_file":"font/custom"}],"font_aliases":[{"alias":"rune","fonts":[{"font_reference":"custom","font_ranges":[{"first":65,"last":65}],"font_language_code":"en_US"}]}]}"#;
    let sheets = compile_faces(&view(vec![archive(
        1,
        &[
            ("font/default8.png", sheet_png(8, 130)),
            ("font/custom.png", sheet_png(8, 65)),
            ("font/font_metadata.json", metadata.to_vec()),
            ("texts/en_US/font/glyph_E0.png", sheet_png(16, 1)),
            ("font/glyph_E0.png", sheet_png(8, 1)),
        ],
    )]))
    .unwrap();
    assert_eq!(
        sheets
            .cells
            .iter()
            .find(|cell| cell.codepoint == 'é')
            .unwrap()
            .size,
        [8, 8]
    );
    assert_eq!(
        sheets
            .cells
            .iter()
            .find(|cell| cell.codepoint == '\u{e001}')
            .unwrap()
            .size,
        [16, 16]
    );
    assert_eq!(sheets.named["rune"].len(), 1);
    assert_eq!(sheets.named["rune"][0].codepoint, 'A');
    assert_eq!(sheets.named["rune"][0].size, [8, 8]);
}

// Packs built from Unicode pages often draw an `SP` label in the space cell; vanilla never shows it.
#[test]
fn a_unicode_sheet_space_cell_draws_nothing() {
    let sheets = compile_faces(&view(vec![archive(
        1,
        &[("font/glyph_00.png", sheet_png(16, u32::from(' ')))],
    )]))
    .unwrap();
    let space = sheets
        .cells
        .iter()
        .find(|cell| cell.codepoint == ' ')
        .unwrap();
    assert_eq!(space.size, [0, 0]);
    assert!(space.rgba8.is_empty());
    assert_eq!(space.advance_64, (assets::texel_size_64(0, 1) / 2) as i16);
}

/// A pack whose font metadata replaces the default face keeps the emoticons that face lacks,
/// drawn by the pack's own emoticon page when it has one and by the built-in page otherwise.
#[test]
fn a_metadata_default_face_keeps_the_emoticons_it_lacks() {
    let list = assets::emoticons::EmoticonList::builtin();
    let a = list.get("xbox_face_button_down").unwrap();
    let y = list.get("xbox_face_button_up").unwrap();
    let metadata = br#"{"version":1,"fonts":[{"font_format":"bitmap","font_name":"default","ascii_font_file":"font/custom"}]}"#;
    let cell = |sheets: &Faces, codepoint: char| {
        sheets
            .cells
            .iter()
            .find(|cell| cell.codepoint == codepoint)
            .cloned()
    };
    let without_page = compile_faces(&view(vec![archive(
        1,
        &[
            ("font/custom.png", sheet_png(8, 65)),
            ("font/font_metadata.json", metadata.to_vec()),
        ],
    )]))
    .expect("sheets");
    assert_eq!(cell(&without_page, 'A').unwrap().size, [8, 8]);
    let builtin = assets::emoticons::builtin_emoticon_cells();
    for emoticon in &builtin {
        assert_eq!(
            cell(&without_page, emoticon.codepoint).as_ref(),
            Some(emoticon)
        );
    }

    let own_page = compile_faces(&view(vec![archive(
        1,
        &[
            ("font/custom.png", sheet_png(8, 65)),
            ("font/font_metadata.json", metadata.to_vec()),
            ("font/glyph_E0.png", sheet_png(8, 3)),
        ],
    )]))
    .expect("sheets");
    assert_eq!(cell(&own_page, y).unwrap().size, [8, 8]);
    assert_eq!(cell(&own_page, a).unwrap().size, [0, 0]);
}

/// Every face naming a sheet shares the pixels of one decode, through aliases too.
#[test]
fn each_sheet_decodes_once_for_every_face_that_names_it() {
    let metadata = br#"{"version":1,"fonts":[{"font_format":"bitmap","font_name":"first","ascii_font_file":"font/default8","unicode_file_prefix":"font/glyph_"},{"font_format":"bitmap","font_name":"second","unicode_file_prefix":"font/glyph_"}],"font_aliases":[{"alias":"third","fonts":[{"font_reference":"first"}]}]}"#;
    let faces = compile_faces(&view(vec![archive(
        1,
        &[
            ("font/default8.png", sheet_png(8, u32::from('A'))),
            ("font/glyph_E1.png", sheet_png(16, 2)),
            ("font/font_metadata.json", metadata.to_vec()),
        ],
    )]))
    .unwrap();
    let pixels = |cells: &[assets::CellGlyph], codepoint: char| {
        let cell = cells.iter().find(|cell| cell.codepoint == codepoint);
        std::sync::Arc::clone(&cell.unwrap().rgba8)
    };
    let icon = pixels(&faces.cells, '\u{e102}');
    assert_eq!(icon.len(), 16 * 16 * 4);
    for name in ["unicode", "first", "second", "third"] {
        let shared = pixels(&faces.named[name], '\u{e102}');
        assert!(std::sync::Arc::ptr_eq(&icon, &shared), "{name}");
    }
    let letter = pixels(&faces.cells, 'A');
    assert_eq!(letter.len(), 8 * 8 * 4);
    for name in ["first", "third"] {
        let shared = pixels(&faces.named[name], 'A');
        assert!(std::sync::Arc::ptr_eq(&letter, &shared), "{name}");
    }
}

/// The packed fonts keep the glyphs of the faces they were compiled from.
#[test]
fn compiled_faces_are_packed_for_the_session() {
    let sheets = compile_session_glyphs(&view(vec![archive(
        1,
        &[("font/glyph_E1.png", sheet_png(64, 2))],
    )]))
    .expect("sheets");
    test_time::eventually("the detached glyph decode", || sheets.is_ready());
    let glyph = sheets
        .glyphs()
        .iter()
        .find(|glyph| glyph.metrics.codepoint == '\u{e102}')
        .unwrap();
    let [left, top, right, bottom] = glyph.metrics.uv;
    assert_eq!([right - left, bottom - top], [64, 64]);
}

/// A font past its pixel limit keeps the cells before it and is counted for the warning.
#[test]
fn a_font_past_its_pixel_limit_is_counted() {
    let view = view(vec![archive(
        1,
        &[
            ("font/custom_E1.png", sheet_png(8, 2)),
            ("font/custom_E2.png", sheet_png(8, 2)),
        ],
    )]);
    let mut sheets = SheetCells::new(view, "en_US".into());
    let mut compile = |limit| {
        sheets.face_limit = limit;
        let mut face = BitmapFace::new(None, Some("font/custom_"));
        while !face.step(&mut sheets) {}
        let drawn: Vec<_> = face
            .cells
            .iter()
            .filter(|cell| cell.size != [0, 0])
            .map(|cell| cell.codepoint)
            .collect();
        (drawn, sheets.truncated)
    };
    let both = 2 * 8 * 8 * 4;
    assert_eq!(compile(both), (vec!['\u{e102}', '\u{e202}'], 0));
    assert_eq!(compile(both - 1), (vec!['\u{e102}'], 1));
}

/// A higher GUI pack may supply strings while the lower pack supplies the glyph page.
#[test]
fn layered_language_and_high_resolution_icons_reach_the_session() {
    let lower = "item.demo:wand.name=§bWand## note\ntile.demo:ore.name=Ore\tcomment\nentity.demo:owl.name=Owl\nform.title=Lower";
    let upper = "  ## notes\nform.title=§a\u{e112} %1$s §r%2$s  ## note";
    let stack = view(vec![
        archive(2, &[("texts/en_US.lang", upper.as_bytes().to_vec())]),
        archive(
            1,
            &[
                ("texts/en_US.lang", lower.as_bytes().to_vec()),
                ("font/glyph_E1.png", crate::test_support::png(512, 512)),
            ],
        ),
    ]);
    let mut runtime = client_ui::ui_runtime::UiRuntime::new(1);
    runtime.set_server_lang(pack_runtime::pack_language::merged_server_lang(&stack));
    runtime.set_session_glyphs(super::decode_now(&stack));
    let translation = runtime.translator();
    assert_eq!(runtime.localized_item_name("demo:wand"), "§bWand");
    assert_eq!(runtime.localized_item_name("demo:ore"), "Ore");
    let label = protocol::format_translation(
        &translation.lookup("form.title").unwrap(),
        &[
            translation
                .lookup("entity.demo:owl.name")
                .unwrap()
                .to_string(),
            "Ready".into(),
        ],
    );
    let spans = ui::parse_bedrock_text(&label, label.len()).unwrap();
    assert_eq!(spans.plain_text(), "\u{e112} Owl Ready  ");
    assert_eq!(spans[0].style.color, ui::BedrockColor::Green);
    for codepoint in ['\u{e112}', '\u{e113}', '\u{e114}', '\u{e115}', '\u{e118}'] {
        let glyph = runtime
            .session_glyphs()
            .glyphs()
            .iter()
            .find(|g| g.metrics.codepoint == codepoint)
            .unwrap();
        assert_eq!(
            glyph.draw_size_64,
            [32 * assets::texel_size_64(0xe1, 32); 2]
        );
    }

    let mut player = player_state::PlayerState::new(1);
    client_ui::test_support::pack_harness::admit_action_form(
        &mut runtime,
        &mut player,
        "",
        &[&label],
    );
    let input = client_ui::test_support::mini_engine_presentation()
        .build(
            &player,
            &runtime,
            0,
            [640, 360],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    assert!(
        input.batches.iter().any(|batch| {
            let page = &input.textures.pages()[batch.texture_page as usize];
            let first = batch.first_index as usize;
            let end = first + batch.index_count as usize;
            page.is_glyph_sheet()
                && input.indices[first..end]
                    .iter()
                    .any(|&index| input.vertices[index as usize].color == [255; 4])
                && page
                    .pixels()
                    .as_chunks::<4>()
                    .0
                    .contains(&[64, 32, 96, 255])
        }),
        "the green form label must preserve the sheet's RGB"
    );
}
