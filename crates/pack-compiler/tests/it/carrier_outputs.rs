use std::{fs, path::Path};

use assets::{
    carriers::WEATHER,
    weather_textures::{
        END_SKY_SIDE, END_SKY_TEXTURE_PATH, WEATHER_SHEET_SIDE, decode_weather_textures,
    },
};

/// Writes an original solid-color weather pack.
fn weather_pack(pack: &Path, color: [u8; 4]) {
    for (name, side) in [
        (
            "textures/environment/weather.png".to_owned(),
            WEATHER_SHEET_SIDE,
        ),
        (format!("{END_SKY_TEXTURE_PATH}.png"), END_SKY_SIDE),
    ] {
        let path = pack.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::RgbaImage::from_pixel(side, side, image::Rgba(color))
            .save(path)
            .unwrap();
    }
}

#[test]
fn parallel_carriers_preserve_other_temporary_files_and_publish_their_own_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("out");
    fs::create_dir_all(&out).unwrap();
    // Carriers share one file stem, so a temporary file named after it alone would collide.
    let first = out.join(WEATHER.output);
    let second = first.with_extension("second");
    let writers = [
        (dir.path().join("a"), &first, [11, 22, 33, 255]),
        (dir.path().join("b"), &second, [44, 55, 66, 255]),
    ];
    for (pack, _, color) in &writers {
        weather_pack(pack, *color);
    }
    // Another writer may already own this sibling, including during a parallel prepare run.
    let occupied = first.with_extension("tmp");
    fs::write(&occupied, b"another writer").unwrap();
    std::thread::scope(|scope| {
        let jobs = writers.each_ref().map(|(pack, out, _)| {
            scope.spawn(move || pack_compiler::compile_weather_textures_to_file(pack, out))
        });
        for job in jobs {
            job.join().unwrap().unwrap();
        }
    });
    for (_, out, color) in &writers {
        let textures = decode_weather_textures(&fs::read(out).unwrap()).unwrap().0;
        assert_eq!(&textures.weather.rgba8[..4], color);
    }
    assert_eq!(fs::read(occupied).unwrap(), b"another writer");
}
