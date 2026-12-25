use std::{error::Error, fmt};

use assets::{AtmosphereRole, AtmosphereTexture};

pub const CLOUD_MASK_SIZE: u32 = 256;
/// Blocks per `clouds.png` texel on each horizontal axis.
pub const CLOUD_CELL_BLOCKS: f32 = 16.0;
pub const CLOUD_THICKNESS_BLOCKS: f32 = 4.0;
/// World span after which the cloud texture repeats.
pub const CLOUD_WORLD_PERIOD: f32 = CLOUD_MASK_SIZE as f32 * CLOUD_CELL_BLOCKS;
/// Overworld cloud height 192 plus the vanilla renderer's 0.33 lift.
pub const CLOUD_UNDERSIDE_Y: f32 = 192.33;
pub const CLOUD_TOP_Y: f32 = CLOUD_UNDERSIDE_Y + CLOUD_THICKNESS_BLOCKS;
pub const MAX_CLOUD_QUADS: usize = (CLOUD_MASK_SIZE as usize * CLOUD_MASK_SIZE as usize / 2) * 6;

/// Vanilla's cloud tessellation colour bake, before conversion
/// to RGBA8. Keep the separate native additions: their f32 rounding is observable
/// when the tessellator truncates the shaded channel back to a byte.
#[must_use]
pub fn cloud_face_shade(normal: [f32; 3]) -> f32 {
    let [x, y, z] = normal.map(|axis| if axis.is_finite() { axis } else { 0.0 });
    (z * z * 0.1 + ((y + 1.0) * 0.5 * 0.55 - x * x * 0.1) + 0.45 + 0.30).clamp(0.0, 1.0)
}

const MASK_SIDE: usize = CLOUD_MASK_SIZE as usize;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(u8)]
pub enum CloudFace {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

impl CloudFace {
    /// Decodes the face stored by cloud mesh buffers.
    pub const fn from_u32(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::Down),
            1 => Some(Self::Up),
            2 => Some(Self::North),
            3 => Some(Self::South),
            4 => Some(Self::West),
            5 => Some(Self::East),
            _ => None,
        }
    }
}

const _: () = assert!(MAX_CLOUD_QUADS == 196_608);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CloudMeshError {
    WrongRole { actual: AtmosphereRole },
    WrongDimensions { width: u32, height: u32 },
    WrongByteLength { actual: usize, expected: usize },
    CapacityOverflow,
    TooManyQuads { actual: usize, max: usize },
}

impl fmt::Display for CloudMeshError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongRole { actual } => {
                write!(
                    formatter,
                    "expected cloud atmosphere texture, got {actual:?}"
                )
            }
            Self::WrongDimensions { width, height } => write!(
                formatter,
                "cloud occupancy texture is {width}x{height}; expected 256x256"
            ),
            Self::WrongByteLength { actual, expected } => write!(
                formatter,
                "cloud occupancy texture has {actual} RGBA bytes; expected {expected}"
            ),
            Self::CapacityOverflow => write!(formatter, "cloud mesh capacity arithmetic overflow"),
            Self::TooManyQuads { actual, max } => {
                write!(formatter, "cloud mesh has {actual} quads; limit is {max}")
            }
        }
    }
}

impl Error for CloudMeshError {}

pub(crate) fn validate_texture(texture: &AtmosphereTexture) -> Result<(), CloudMeshError> {
    if texture.role != AtmosphereRole::Clouds {
        return Err(CloudMeshError::WrongRole {
            actual: texture.role,
        });
    }
    if texture.width != CLOUD_MASK_SIZE || texture.height != CLOUD_MASK_SIZE {
        return Err(CloudMeshError::WrongDimensions {
            width: texture.width,
            height: texture.height,
        });
    }
    let expected = MASK_SIDE
        .checked_mul(MASK_SIDE)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or(CloudMeshError::CapacityOverflow)?;
    if texture.rgba8.len() != expected {
        return Err(CloudMeshError::WrongByteLength {
            actual: texture.rgba8.len(),
            expected,
        });
    }
    Ok(())
}
