//! Artwork synchronization through the painted-frame publication boundary.

use super::*;
use crate::ui_runtime::presentation::dynamic_textures;
use json_ui::TextureSource as _;
use ui_engine::{
    atlas::ServerAtlas,
    sources::{ImageWork, RemoteImage, RemoteSource},
    textures::TextureSet,
};

/// Encodes a source too large for a shared page, with deterministic pixels.
fn png(color: u8) -> Vec<u8> {
    sized_png([512; 2], color)
}

/// Encodes a source of one color.
fn sized_png([width, height]: [u32; 2], color: u8) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(width, height, image::Rgba([color, 2, 3, 255]))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

/// A download whose completion the test publishes without wall-clock waits.
struct Download(std::sync::Mutex<RemoteImage>);

impl RemoteSource for Download {
    /// Returns the current asynchronous delivery state.
    fn state(&self, _: &str) -> RemoteImage {
        self.0.lock().unwrap().clone()
    }
}

/// Uses inline image work so source publication depends only on explicit test actions.
fn presentation() -> UiPresentationRuntime {
    let mut runtime = crate::test_support::mini_engine_presentation();
    let textures = &mut runtime.engine.as_mut().unwrap().textures;
    let (first, server) = (textures.first_page, textures.server_page);
    *textures = TextureSet::new(
        first,
        Arc::new(Download(std::sync::Mutex::new(RemoteImage::Failed))),
        ImageWork::inline(),
    );
    textures.set_atlas(ServerAtlas::new(&[], None, 1), server);
    runtime.finish_menu_artwork();
    runtime.sync_server_ui_pages();
    runtime
}

/// Replaces the atlas and draws its named sources before the real publication boundary.
fn install(runtime: &mut UiPresentationRuntime, files: &[(&str, Vec<u8>)]) {
    let owned: Vec<_> = files
        .iter()
        .map(|(key, bytes)| (format!("{key}.png"), bytes.clone()))
        .collect();
    let textures = &mut runtime.engine.as_mut().unwrap().textures;
    textures.set_atlas(ServerAtlas::new(&owned, None, 1), textures.server_page);
    textures
        .atlas_mut()
        .require(files.iter().map(|entry| entry.0));
}

/// The server's own textures: enough to fill every slot, and icons past the shared pages.
fn crowded_pack() -> Vec<(String, Vec<u8>)> {
    let groups = render_model::UI_SERVER_IMAGE_GROUPS;
    let slots = groups
        .iter()
        .flat_map(|group| group.slots().map(move |_| [group.image_side, 8]));
    let icons = std::iter::repeat_n([128, 128], ui_engine::pages::SERVER_UI_PAGES + 4);
    (0u8..)
        .zip(slots.chain(icons))
        .map(|(index, size)| {
            (
                format!("textures/server{index:02}.png"),
                sized_png(size, index),
            )
        })
        .collect()
}

/// Installs `files` as a server pack does and draws them all in one frame.
fn draw_pack(runtime: &mut UiPresentationRuntime, files: &[(String, Vec<u8>)]) {
    let textures = &mut runtime.engine.as_mut().unwrap().textures;
    let pages = ui_engine::pages::SERVER_UI_PAGES;
    textures.set_atlas(ServerAtlas::new(files, None, pages), textures.server_page);
    let atlas = textures.atlas_mut();
    atlas.begin_frame();
    atlas.require(files.iter().map(|(path, _)| path.trim_end_matches(".png")));
    runtime.sync_server_ui_pages();
}

/// GPU bytes the current catalog allocates.
fn resident_bytes(runtime: &UiPresentationRuntime) -> usize {
    runtime.images.textures.resident_plan().bytes()
}

/// A server that fills every image slot requests no launcher repack and takes no place from
/// the Dressing Room's thumbnails and gallery textures.
#[test]
fn server_images_leave_the_art_pages_to_menu_and_cosmetic_art() {
    let gallery = render_model::hats::fixture::gallery();
    let all = cosmetics::Item::all();
    let visible: Vec<_> = gallery
        .iter()
        .map(|item| all.iter().position(|candidate| candidate == item).unwrap())
        .collect();
    let mut runtime = presentation();
    runtime.sync_artwork_set(ArtworkSet {
        images: vec![("world-thumbnail".into(), png(4).into())],
        cosmetics: cosmetic_requests::requested(&[], &visible, true),
        ..Default::default()
    });
    runtime.finish_menu_artwork();
    let requested = runtime.menu.menu_artwork_loader.requested;
    let keys = |runtime: &UiPresentationRuntime| -> Vec<_> {
        sources(&runtime.menu.menu_artwork_set)
            .iter()
            .map(Source::key)
            .collect()
    };
    let expected = keys(&runtime);
    for item in gallery {
        let thumbnail = item.thumbnail_key();
        assert!(expected.iter().any(|key| key.0 == thumbnail), "{thumbnail}");
    }
    let drawn = runtime.menu.menu_artwork.refs.clone();
    assert!(drawn.contains_key("world-thumbnail"));

    draw_pack(&mut runtime, &crowded_pack());
    assert_eq!(runtime.menu.menu_artwork_loader.requested, requested);
    assert!(keys(&runtime) == expected);
    assert!(runtime.menu.menu_artwork.refs == drawn);
}

/// Unchanged frames publish nothing: no page rebuild, no artwork request, no allocation.
#[test]
fn unchanged_server_images_publish_nothing() {
    let mut runtime = presentation();
    draw_pack(&mut runtime, &crowded_pack());
    let requested = runtime.menu.menu_artwork_loader.requested;
    let published = Arc::clone(&runtime.images.textures);
    let (_, allocations) = test_alloc::measure(|| {
        for _ in 0..100 {
            runtime.sync_server_ui_pages();
        }
    });
    assert_eq!(allocations.calls, 0);
    assert_eq!(runtime.menu.menu_artwork_loader.requested, requested);
    assert!(Arc::ptr_eq(&runtime.images.textures, &published));
}

/// Every image a slot holds publishes its own pixels at its source size, on the page its draws
/// name.
#[test]
fn slot_images_publish_the_pixels_their_draws_sample() {
    let mut runtime = presentation();
    let files = crowded_pack();
    draw_pack(&mut runtime, &files);
    let engine = runtime.engine.as_ref().unwrap();
    let atlas = engine.textures.lock();
    let textures = ui_engine::textures::Textures {
        assets: engine.assets(),
        set: &engine.textures,
        atlas: &atlas,
        images: None,
    };
    let first_slot =
        runtime.images.textures.dynamic_start() + render_model::UI_SERVER_IMAGE_PAGE_OFFSET;
    let slots = first_slot..first_slot + render_model::UI_SERVER_IMAGE_PAGES;
    let mut slotted = 0;
    for (color, (path, _)) in (0u8..).zip(&files) {
        let key = path.trim_end_matches(".png");
        let Some((page, rect)) = textures.sprite(key) else {
            assert!(
                usize::from(color) >= slots.len() + ui_engine::pages::SERVER_UI_PAGES,
                "{key} is not drawn"
            );
            continue;
        };
        let page = usize::from(page);
        slotted += usize::from(slots.contains(&page));
        let page = &runtime.images.textures.pages()[page];
        let [left, top, width, height] = rect.map(|edge| edge as usize);
        assert_eq!(
            textures.texture(key).unwrap().pixels,
            [width as f64, height as f64]
        );
        for [x, y] in [[left, top], [left + width - 1, top + height - 1]] {
            let texel = (y * page.dimensions()[0] as usize + x) * 4;
            assert_eq!(page.pixels()[texel..texel + 4], [color, 2, 3, 255]);
        }
    }
    assert_eq!(slotted, slots.len());
}

/// Slots cost GPU memory only while a server's images need them: a replaced pack and an ended
/// session both give all of it back.
#[test]
fn pack_reloads_and_session_ends_release_slot_memory() {
    let mut runtime = presentation();
    dynamic_textures::observe_session(&mut runtime, 1);
    draw_pack(&mut runtime, &[]);
    let idle = resident_bytes(&runtime);
    let files = crowded_pack();
    let slot_bytes: usize = render_model::UI_SERVER_IMAGE_GROUPS
        .iter()
        .map(|group| group.slots().len() * (group.page_side as usize).pow(2) * 4)
        .sum();
    draw_pack(&mut runtime, &files);
    assert!(resident_bytes(&runtime) >= idle + slot_bytes);
    draw_pack(&mut runtime, &[]);
    assert_eq!(resident_bytes(&runtime), idle, "a new pack starts empty");

    draw_pack(&mut runtime, &files);
    dynamic_textures::observe_session(&mut runtime, 2);
    runtime.sync_server_ui_pages();
    assert!(runtime.server_ui_slot_pages().is_empty());
    assert!(resident_bytes(&runtime) < idle + slot_bytes);
    let first = runtime.images.textures.dynamic_start() + render_model::UI_SERVER_IMAGE_PAGE_OFFSET;
    let slots =
        &runtime.images.textures.pages()[first..first + render_model::UI_SERVER_IMAGE_PAGES];
    assert!(slots.iter().all(|page| page.dimensions() == [1; 2]));
}

/// A wait with no request in flight must not listen for a result that will never come.
#[test]
fn waiting_for_installed_artwork_leaves_the_results_alone() {
    let mut runtime = presentation();
    let loader = &mut runtime.menu.menu_artwork_loader;
    assert!(loader.settled());
    let (done, results) = crossbeam_channel::unbounded();
    loader.results = results;
    done.send(Packed {
        id: loader.requested + 1,
        complete: true,
        pages: Vec::new(),
        refs: HashMap::new(),
    })
    .unwrap();
    drop(done);
    loader.wait();
    assert_eq!(loader.results.len(), 1);
}

#[test]
fn unchanged_gallery_polls_and_installs_worker_results_and_resets_its_request() {
    use launcher::menu::{MenuScreen, MenuView};
    let mut runtime = presentation();
    let mut view = MenuView::new(true, "Fixture".into());
    view.screen = MenuScreen::DressingRoom;
    runtime.sync_menu_artwork_view(&view);
    runtime.finish_menu_artwork();
    assert!(!runtime.sync_menu_artwork_view(&view));
    assert!(runtime.menu.menu_artwork_loader.gallery.is_some());
    let requested = runtime.menu.menu_artwork_loader.requested;
    let (done, results) = crossbeam_channel::unbounded();
    runtime.menu.menu_artwork_loader.results = results;
    let side = render_model::UI_ART_PAGE_SIDE;
    done.send(Packed {
        id: requested,
        complete: true,
        pages: vec![
            render_model::UiTexturePage::owned(
                [side; 2],
                vec![71; (side * side * 4) as usize].into(),
            )
            .unwrap(),
        ],
        refs: HashMap::from([(
            "completed-gallery".into(),
            IconRef {
                color_mask: None,
                page: 0,
                uv: [0, 0, 2, 2],
                glint: false,
            },
        )]),
    })
    .unwrap();
    assert!(runtime.sync_menu_artwork_view(&view));
    assert_eq!(runtime.menu.menu_artwork_loader.requested, requested);
    let icon = runtime.menu_artwork_icon("completed-gallery").unwrap();
    assert_eq!(
        runtime.images.textures.pages()[usize::from(icon.page)].pixels()[..4],
        [71; 4]
    );
    assert!(runtime.menu.menu_artwork_loader.pending().is_none());
    dynamic_textures::observe_session(&mut runtime, 1);
    dynamic_textures::observe_session(&mut runtime, 2);
    assert!(runtime.menu.menu_artwork_loader.gallery.is_none());
    runtime.sync_menu_artwork_view(&view);
    assert!(runtime.menu.menu_artwork_loader.gallery.is_some());
}

/// An installed source whose encoded length exercises background file completion.
struct LocalImage(Vec<u8>);

impl ui_engine::sources::LocalPack for LocalImage {
    /// Reports just the named fixture image.
    fn file_size(&self, relative: &str) -> Option<u64> {
        (relative == "textures/async.png").then_some(self.0.len() as u64)
    }

    /// Returns bounded fixture bytes to the source-read worker.
    fn read(&self, relative: &str, limit: u64) -> Option<Vec<u8>> {
        (relative == "textures/async.png" && self.0.len() as u64 <= limit).then(|| self.0.clone())
    }
}

#[test]
fn a_file_read_in_the_background_publishes_its_slot_page() {
    let mut runtime = presentation();
    let mut bytes = png(19);
    bytes.resize(resource_pack::MAX_INLINE_TEXTURE_BYTES as usize + 1, 0);
    let textures = &mut runtime.engine.as_mut().unwrap().textures;
    let (first, server) = (textures.first_page, textures.server_page);
    *textures = TextureSet::new(
        first,
        Arc::new(Download(std::sync::Mutex::new(RemoteImage::Failed))),
        ImageWork::default(),
    );
    textures.set_atlas(ServerAtlas::new(&[], None, 1), server);
    textures.set_fallbacks(HashMap::new(), Arc::new(LocalImage(bytes)));
    assert!(textures.lock().fallback_size("textures/async").is_none());
    runtime.sync_server_ui_pages();
    let requested = runtime.menu.menu_artwork_loader.requested;
    test_time::eventually(
        "installed image completion reaches the presentation",
        || {
            runtime.poll_server_ui_images();
            runtime
                .engine
                .as_ref()
                .unwrap()
                .textures
                .lock()
                .fallback_size("textures/async")
                .is_some()
        },
    );
    test_time::eventually("the installed image reaches the texture catalog", || {
        let atlas = runtime.engine.as_mut().unwrap().textures.atlas_mut();
        atlas.require(["textures/async"]);
        runtime.sync_server_ui_pages();
        runtime
            .server_ui_slot_pages()
            .iter()
            .any(|page| page.pixels()[..4] == [19, 2, 3, 255])
    });
    assert_eq!(runtime.menu.menu_artwork_loader.requested, requested);
}

#[test]
fn simultaneous_mod_modal_and_server_pages_all_publish_without_an_artwork_change() {
    use mod_ui::{experience_modal::ExperienceModal, mod_screens::ModScreensInput};
    use server_experience::screen;
    use ui_engine::{engine::screen::PaintFrame, frame::EngineFrame, text_metrics::TextMetrics};
    let mut runtime = presentation();
    let files = Arc::new(screen::Files {
        namespace: "fixture".into(),
        templates: [("ui/panel.json".into(), br#"{"namespace":"fixture","panel":{"type":"image","size":[16,16],"texture":"textures/fixture"}}"#.to_vec())].into(),
        textures: vec![("textures/fixture.png".into(), png(31))],
    });
    let mut modal = screen::Modal::default();
    modal.open(Some("ui/panel.json".into()));
    runtime.set_experience_modal(Some(ExperienceModal {
        bundle: "fixture",
        files: &files,
        modal: &modal,
    }));
    let template = "ui/panel.json".to_owned();
    runtime.set_mod_screens(Some(ModScreensInput {
        id: "fixture",
        files: &files,
        overlay: None,
        view: Some(&template),
        focus: None,
        data: &modal,
    }));
    let container = EngineFrame {
        hits: Arc::from([]),
        report: Default::default(),
        cancel_target: None,
        origin: [0.0; 2],
        scale: 1.0,
        panel: Some([20.0, 20.0, 32.0, 32.0]),
        edit_texts: Vec::new(),
        top: Vec::new(),
    };
    let mut nodes = Vec::new();
    let mut next = 1;
    let mut paint = PaintFrame {
        layouts: &mut runtime.text.layouts,
        font: &runtime.text.font,
        metrics: TextMetrics::for_viewport([640, 480], ui::DpiScale::new(1.0).unwrap(), None),
        solid_page: runtime.images.solid_texture_page,
        safe_area: runtime.safe_area,
        content: [640.0, 480.0],
        translate: &|_| None,
        language: [0; 3],
        now: 0.0,
        nodes: &mut nodes,
        next: &mut next,
        renderers: &mut [],
    };
    runtime.screens.mod_ui.paint_experience_modal(
        runtime.engine.as_deref(),
        &mut paint,
        true,
        &[],
        |_| Default::default(),
    );
    runtime.screens.mod_ui.paint_mod_screens(
        runtime.engine.as_deref(),
        Some(&container),
        &mut paint,
        0,
        &[],
        || Some("fixture"),
    );
    install(
        &mut runtime,
        &[("small", {
            let mut bytes = Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(4, 4, image::Rgba([47; 4]))
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            bytes.into_inner()
        })],
    );
    let requested = runtime.menu.menu_artwork_loader.requested;
    runtime.sync_server_ui_pages();
    assert_eq!(runtime.menu.menu_artwork_loader.requested, requested);
    for pages in [
        runtime.screens.mod_ui.experience_modal_pages(),
        runtime.screens.mod_ui.mod_screen_pages(),
        runtime.server_ui_pages(),
    ] {
        assert!(
            !pages.is_empty(),
            "every source published its changed pages"
        );
        let published = &pages[0];
        assert!(
            runtime
                .images
                .textures
                .pages()
                .iter()
                .any(|page| page.identity() == published.identity())
        );
    }
}

#[test]
fn storage_icons_follow_filtered_rows_and_corrupt_images_leave_the_placeholder() {
    use launcher::menu::{
        MenuAction, MenuScreen,
        settings_storage::{SECTION_INDEX, StorageAction, StorageItem},
    };
    let mut view = launcher::menu::MenuView::new(true, "Player".into());
    view.screen = MenuScreen::Settings;
    view.settings.section = SECTION_INDEX;
    Arc::make_mut(&mut view.storage).cached = vec![
        StorageItem {
            name: "Cloud Islands".into(),
            path: "first.mcpack".into(),
            icon: Some(png(7).into()),
            ..Default::default()
        },
        StorageItem {
            name: "Harbor".into(),
            path: "second.mcpack".into(),
            icon: Some(Arc::from(b"broken PNG".as_slice())),
            ..Default::default()
        },
    ];
    view.storage_query = "harbor".into();
    let visible = view_images(&view, &[]);
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].0, view.storage.cached[1].icon_key());
    let source = Source::Bytes(visible[0].0.clone(), visible[0].1.clone());
    let mut cache = DecodeCache::default();
    cache.decode(std::slice::from_ref(&source));
    assert!(cache.get(&source.key()).is_none());
    let hits = [(
        MenuAction::SettingsStorage(StorageAction::DeletePack(0)),
        ui::UiRect::new(
            ui::UiPoint::new(0.0, 0.0).unwrap(),
            ui::UiPoint::new(10.0, 10.0).unwrap(),
        )
        .unwrap(),
    )];
    let source = view_images(&view, &hits).into_iter().next().unwrap();
    let source = Source::Bytes(source.0, source.1);
    cache.decode(std::slice::from_ref(&source));
    assert!(cache.get(&source.key()).is_some());
}
