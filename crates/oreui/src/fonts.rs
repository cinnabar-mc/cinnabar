//! Shipped compiled faces: OreUI's semantic text styles and the JSON-UI `smooth` face.

use std::{
    collections::BTreeMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::Arc,
};

use assets::{FontRendering, RuntimeFontCatalog};

use assets::carriers;
use ui::oreui_theme::OreUiFont;

/// Attaches valid optional face bundles, retaining the default font for unavailable faces.
/// Faces map only their own ranges, so none attach without the shared Sans fallback.
pub fn install(base: Arc<RuntimeFontCatalog>, compiled_dir: &Path) -> Arc<RuntimeFontCatalog> {
    let mut combined = (*base).clone();
    // Faces decode concurrently but attach in `ALL` order, keeping page indices deterministic;
    // the smooth bundle decodes alongside them and attaches last.
    let (fallback, loaded, smooth_loaded) = std::thread::scope(|scope| {
        let loads = OreUiFont::ALL.map(|face| {
            let path = compiled_dir.join(face.carrier().output);
            scope.spawn(move || {
                let font = load_bundle(face.carrier(), &path);
                (face, path, font)
            })
        });
        let smooth_path = compiled_dir.join(carriers::FONT_SMOOTH.output);
        let load_path = smooth_path.clone();
        let smooth_load = scope.spawn(move || load_bundle(&carriers::FONT_SMOOTH, &load_path));
        let fallback = shared_fallback(&mut combined, compiled_dir);
        let loaded = loads.map(|load| {
            load.join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        });
        let smooth = smooth_load
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        (fallback, loaded, (smooth_path, smooth))
    });
    let fallback = match fallback {
        Ok(fallback) => fallback,
        Err(reason) => {
            tracing::warn!(
                "OreUI faces unavailable without their Sans fallback ({reason}); using default font"
            );
            return base;
        }
    };
    let mut installed = 0;
    for (face, path, font) in loaded {
        match font.and_then(|(font, sizes)| {
            combined
                .with_named_face(face.name(), &font, &sizes, Some(&fallback))
                .map_err(|e| e.to_string())
        }) {
            Ok(font) => {
                combined = font;
                installed += 1;
            }
            Err(reason) => tracing::warn!(
                "{} unavailable at {} ({reason}); using default font; rebuild with make {}-assets",
                face.name(),
                path.display(),
                face.carrier().name
            ),
        }
    }
    if install_smooth(&mut combined, &fallback, smooth_loaded) {
        installed += 1;
    }
    if installed == 0 {
        base
    } else {
        Arc::new(combined)
    }
}

/// Attaches the JSON-UI `smooth` face's bundle under its family name, which its
/// carrier alias resolves; characters it lacks draw through the Sans fallback.
/// A missing or invalid carrier leaves `smooth` on the default font.
fn install_smooth(
    combined: &mut RuntimeFontCatalog,
    fallback: &Arc<RuntimeFontCatalog>,
    (path, loaded): (
        PathBuf,
        Result<(RuntimeFontCatalog, BTreeMap<u32, RuntimeFontCatalog>), String>,
    ),
) -> bool {
    let carrier = &carriers::FONT_SMOOTH;
    let profile = carrier.font_face.unwrap();
    match loaded.and_then(|(font, sizes)| {
        combined
            .with_named_face(profile.name, &font, &sizes, Some(fallback))
            .map_err(|e| e.to_string())
    }) {
        Ok(font) => {
            *combined = font;
            true
        }
        Err(reason) => {
            tracing::warn!(
                "{} unavailable at {} ({reason}); using default font; rebuild with make {}-assets",
                profile.name,
                path.display(),
                carrier.name
            );
            false
        }
    }
}

/// Returns the shipped Sans catalog that draws characters outside the faces' native ranges,
/// reusing the default font's pages when it is that carrier.
fn shared_fallback(
    combined: &mut RuntimeFontCatalog,
    compiled_dir: &Path,
) -> Result<Arc<RuntimeFontCatalog>, String> {
    let sans = carriers::FONT.font_face.unwrap();
    let manifest = assets::canonical_source_manifest_sha256(sans.manifest);
    let font = if combined.identity().source_manifest_sha256 == manifest {
        combined.clone()
    } else {
        let decoded = RuntimeFontCatalog::decode(
            &read_bounded(&compiled_dir.join(carriers::FONT.output))?,
            manifest,
        )
        .map_err(|e| e.to_string())?
        .with_coverage_pages();
        *combined = combined
            .with_named_font(sans.name, &decoded)
            .map_err(|e| e.to_string())?;
        combined.font_named(sans.name).clone()
    };
    font.with_line_metrics(sans.line_metrics())
        .map(Arc::new)
        .map_err(|e| e.to_string())
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(assets::MAX_FONT_CARRIER_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > assets::MAX_FONT_CARRIER_BYTES {
        return Err("font carrier exceeds its byte bound".into());
    }
    Ok(bytes)
}

/// Returns the face's distance field and its exact small sizes, validated against the pinned
/// source manifest.
fn load_bundle(
    carrier: &carriers::Carrier,
    path: &Path,
) -> Result<(RuntimeFontCatalog, BTreeMap<u32, RuntimeFontCatalog>), String> {
    let bytes = read_bounded(path)?;
    let profile = carrier.font_face.unwrap();
    let manifest = assets::canonical_source_manifest_sha256(profile.manifest);
    let spacing = shipped_spacing(profile)?;
    let (mut font, mut sizes) = (None, BTreeMap::new());
    for (em, rendering, raster) in
        assets::decode_font_face_bundle(&bytes, manifest).map_err(|e| e.to_string())?
    {
        let raster = raster
            .with_line_metrics(profile.line_metrics_at(em))
            .map_err(|e| e.to_string())?
            .with_rendering(rendering)
            .with_coverage_pages();
        let raster = with_spacing(&spacing, em, raster)?;
        match rendering {
            FontRendering::NativeSdf => font = Some(raster),
            FontRendering::NativeCoverage => {
                sizes.insert(em, raster);
            }
            FontRendering::Coverage | FontRendering::OutlineCoverage => {
                return Err("face bundle holds a non-native raster".into());
            }
        }
    }
    Ok((
        font.ok_or("face bundle has no distance-field raster")?,
        sizes,
    ))
}

/// Reads the generated pair spacing, in thousandths of an em, from the pinned manifest.
fn shipped_spacing(profile: assets::carriers::FontFace) -> Result<Vec<(char, char, i32)>, String> {
    #[derive(serde::Deserialize)]
    struct Spacing {
        #[serde(default)]
        kerning_em_1000: Vec<(char, char, i32)>,
    }
    serde_json::from_slice::<Spacing>(profile.manifest)
        .map(|spacing| spacing.kerning_em_1000)
        .map_err(|e| e.to_string())
}

/// Applies pair spacing in the fixed-point pen units of a raster with an `em`-pixel em.
fn with_spacing(
    spacing: &[(char, char, i32)],
    em: u32,
    font: RuntimeFontCatalog,
) -> Result<RuntimeFontCatalog, String> {
    let pairs = spacing
        .iter()
        .filter_map(|&(left, right, value)| {
            if font.glyph(left).is_none() || font.glyph(right).is_none() {
                return None;
            }
            let scaled = i64::from(value) * i64::from(em) * 64;
            let fixed = scaled.signum() * ((scaled.abs() + 500) / 1000);
            Some(((left, right), fixed as i32))
        })
        .collect();
    font.with_kerning(pairs).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
