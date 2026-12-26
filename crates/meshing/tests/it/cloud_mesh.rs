use assets::{AtmosphereRole, AtmosphereTexture};
use meshing::{
    CLOUD_CELL_BLOCKS, CLOUD_MASK_SIZE, CLOUD_TOP_Y, CLOUD_UNDERSIDE_Y, CLOUD_WORLD_PERIOD,
    CloudMeshError,
    cloud_viewport::{CloudViewport, ViewportCloudQuad, mesh_cloud_viewport},
};

#[test]
fn cloud_texture_validation_rejects_wrong_role_dimensions_and_byte_length() {
    let mut wrong_role = empty_cloud_texture();
    wrong_role.role = AtmosphereRole::Sun;
    assert_eq!(
        mesh(&wrong_role),
        Err(CloudMeshError::WrongRole {
            actual: AtmosphereRole::Sun,
        })
    );

    let mut wrong_dimensions = empty_cloud_texture();
    wrong_dimensions.width = CLOUD_MASK_SIZE - 1;
    assert_eq!(
        mesh(&wrong_dimensions),
        Err(CloudMeshError::WrongDimensions {
            width: CLOUD_MASK_SIZE - 1,
            height: CLOUD_MASK_SIZE,
        })
    );

    let mut wrong_length = empty_cloud_texture();
    wrong_length.rgba8 = vec![0; wrong_length.rgba8.len() - 1].into_boxed_slice();
    assert_eq!(
        mesh(&wrong_length),
        Err(CloudMeshError::WrongByteLength {
            actual: (CLOUD_MASK_SIZE * CLOUD_MASK_SIZE * 4 - 1) as usize,
            expected: (CLOUD_MASK_SIZE * CLOUD_MASK_SIZE * 4) as usize,
        })
    );
}

#[test]
fn cloud_layer_keeps_its_height_thickness_and_period() {
    assert_eq!(CLOUD_UNDERSIDE_Y, 192.33);
    assert_eq!(CLOUD_TOP_Y - CLOUD_UNDERSIDE_Y, 4.0);
    assert_eq!((CLOUD_CELL_BLOCKS, CLOUD_WORLD_PERIOD), (16.0, 4096.0));
}

fn mesh(texture: &AtmosphereTexture) -> Result<Vec<ViewportCloudQuad>, CloudMeshError> {
    let viewport = CloudViewport::try_new([0.0; 2], 64, 1, false, false).unwrap();
    mesh_cloud_viewport(texture, viewport)
}

fn empty_cloud_texture() -> AtmosphereTexture {
    AtmosphereTexture {
        role: AtmosphereRole::Clouds,
        source_path: "textures/environment/clouds.png".into(),
        source_bytes: 1,
        source_sha256: [1; 32],
        pixels_sha256: [2; 32],
        width: CLOUD_MASK_SIZE,
        height: CLOUD_MASK_SIZE,
        rgba8: vec![0; (CLOUD_MASK_SIZE * CLOUD_MASK_SIZE * 4) as usize].into_boxed_slice(),
    }
}
