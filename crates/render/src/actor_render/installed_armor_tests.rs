use super::*;
use assets::carriers::{COMPILED_DIR, ENTITY, EQUIPMENT};
use render_model::{EquipmentRaster, equipment_geometry, equipment_rig_id, find_geometry_index};

/// Only an absent installation may skip this check.
fn carrier(name: &str) -> Option<Vec<u8>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(COMPILED_DIR)
        .join(name);
    match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "missing fixture: installed armor at {} (make assets)",
                path.display()
            );
            None
        }
        Err(error) => panic!("{}: {error}", path.display()),
    }
}

/// Compatible metal kits draw once per slot and keep every visible triangle in model order.
#[test]
fn installed_mixed_armor_batches_across_materials() {
    let (Some(entities), Some(equipment)) = (carrier(ENTITY.output), carrier(EQUIPMENT.output))
    else {
        return;
    };
    let catalog = assets::RuntimeEquipmentCatalog::decode(&equipment).unwrap();
    let entities = assets::RuntimeEntityAssets::decode(&entities).unwrap();
    assert_eq!(
        entities.carrier_identity(),
        Some(catalog.entity_blob_sha256())
    );
    let mut indexed = 0;
    for slot in ["helmet", "chestplate", "leggings", "boots"] {
        let name = format!("geometry.player.armor.{slot}");
        let index = find_geometry_index(&entities, &name).unwrap();
        let mesh = equipment_geometry(&entities, index as usize, equipment_rig_id(index)).unwrap();
        let rasters = ["iron", "golden", "copper"].map(|metal| {
            let item = format!("minecraft:{metal}_{slot}");
            let binding = catalog
                .bindings_for(&item)
                .iter()
                .find(|entry| entry.geometry.identifier.as_ref() == name)
                .unwrap();
            let sheet = catalog.texture(&binding.texture.identifier).unwrap();
            EquipmentRaster {
                width: sheet.width,
                height: sheet.height,
                rgba8: Arc::clone(&sheet.rgba8),
            }
        });
        let mut frame = worn(&rasters, 128);
        set_model(&mut frame, mesh.vertices.to_vec());
        frame.rig.previous_bones = vec![[[0.0; 4]; 3]; mesh.bone_pivots.len()].into();
        frame.rig.current_bones = Arc::clone(&frame.rig.previous_bones);
        for entry in Arc::make_mut(&mut frame.rig.manifest) {
            entry.rig = mesh.id;
            entry.bone_count = mesh.bone_pivots.len() as u32;
        }
        indexed += usize::from(check_batch(&frame, &mesh.vertices, &rasters));
    }
    assert!(indexed > 0, "the crowd exercised only whole-model draws");
}

/// Checks recorded draws and expands the shared index range against each unbatched layer.
fn check_batch(
    frame: &ActorRenderFrame,
    model: &[ActorRigVertex],
    rasters: &[EquipmentRaster],
) -> bool {
    let mut prepared = Fixture::new();
    let [solid, cutout] = prepared.prepare(frame);
    assert_eq!(solid.len() + cutout.len(), 1);
    let is_solid = !solid.is_empty();
    let draw = solid.into_iter().chain(cutout).next().unwrap();
    assert_eq!(draw.1, 0..frame.rig.instances.len() as u32);
    let mut app = fixture();
    draw_frame(&mut app, frame);
    compile(&mut app, ActorMaterial::default().legacy_worn(false));
    drawn(&app);
    let spans = draw_frame(&mut app, &next(frame));
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].count, draw.1.end);
    let recorded = drawn(&app);
    if draw.0.is_some() {
        assert_eq!(recorded, [(is_solid, draw.clone())]);
    } else {
        assert!(recorded.is_empty());
        assert_eq!(spans[0].vertex_count, model.len() as u32);
    }
    for (i, instance) in frame.rig.instances.iter().enumerate() {
        assert_eq!(instance.texture_layer as usize, i % rasters.len());
    }
    for sheet in rasters {
        let faces =
            SkinFaces::sort_rgba8(model, &sheet.rgba8, [sheet.width, sheet.height]).unwrap();
        assert_eq!(is_solid, faces.cutout.is_empty());
        let mut visible = faces.solid;
        visible.extend(faces.cutout);
        visible.sort_unstable();
        assert!(!visible.is_empty());
        if let Some(range) = &draw.0 {
            let ((_, indices), _) = prepared
                .faces
                .equipment
                .iter()
                .find(|(_, start)| **start == range.start)
                .unwrap();
            assert_eq!(range.len(), visible.len());
            for (&packed, original) in indices[..range.len()].iter().zip(visible) {
                assert_eq!(
                    bytemuck::bytes_of(&model[usize::from(packed)]),
                    bytemuck::bytes_of(&model[original as usize])
                );
            }
        } else {
            assert_eq!(visible.len(), model.len());
        }
    }
    draw.0.is_some()
}
