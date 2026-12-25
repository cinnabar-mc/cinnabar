use super::*;

/// Quads from three pages of one array share a draw, and each still samples its own page.
#[test]
fn one_draw_samples_every_page_it_covers() {
    let colors = [[200, 30, 40, 255], [20, 180, 60, 255], [50, 70, 220, 255]];
    let mut input = scene();
    input.vertices = Arc::from([]);
    input.indices = Arc::from([]);
    input.batches = Arc::from([]);
    input.textures = Arc::new(
        UiTextureCatalog::new(
            colors
                .map(|color: [u8; 4]| UiTexturePage::owned([2, 2], color.repeat(4).into()).unwrap())
                .to_vec(),
            colors.len(),
        )
        .unwrap(),
    );
    let pages = [2, 0, 1, 0, 2, 1, 1, 0];
    for (column, &page) in pages.iter().enumerate() {
        let left = column as f32 * 8.0;
        quad(
            &mut input,
            [left, 0.0, left + 8.0, SIDE as f32],
            [255; 4],
            page,
            None,
        );
    }
    let locations = input.textures.resident_plan().locations();
    assert_eq!(
        super::super::super::draw_count(&input.batches, locations),
        1
    );
    let Some(raster) = Raster::new(&input) else {
        return;
    };
    let output = target(&raster.gpu, false);
    raster.draw(&input, &output, None);
    let pixels = raster.pixels(&output);
    for (x, pixel) in pixels.as_chunks::<4>().0[..SIDE as usize]
        .iter()
        .enumerate()
    {
        assert_eq!(*pixel, colors[pages[x / 8] as usize], "column {x}");
    }
}
