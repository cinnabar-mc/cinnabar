use pack_compile_input::image::replicated_tile;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use sha2::{Digest, Sha256};

use assets::{AssetError, TextureMip, TextureRef, texture::flipbook::FlipbookSource};

use pack_compile_input::{
    PackSources,
    image::{build_texture_mip_chain, diagnostic_pixels, normalize_texture_tile},
};

#[cfg(test)]
const TEXTURE_PAGE_BIT: u32 = 1 << 31;
#[cfg(test)]
const TEXTURE_LAYER_MASK: u32 = 0x1fff;
/// Physical layer budget used by offline carrier pages.
pub(crate) const MAX_LAYERS_PER_PAGE: u32 = assets::MAX_CARRIER_TEXTURE_LAYERS as u32;
const MAX_TEXTURE_PAGES: u32 = assets::MAX_CARRIER_TEXTURE_PAGES as u32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct AnimationLimits {
    pub max_layers_per_page: u32,
    pub max_pages: u32,
}

impl AnimationLimits {
    fn validate(self) -> Result<Self, AssetError> {
        if self.max_layers_per_page == 0
            || self.max_layers_per_page > MAX_LAYERS_PER_PAGE
            || self.max_pages == 0
            || self.max_pages > MAX_TEXTURE_PAGES
        {
            return Err(AssetError::InvalidAnimationLimits {
                max_layers_per_page: self.max_layers_per_page,
                max_pages: self.max_pages,
            });
        }
        Ok(self)
    }

    fn capacity(self) -> usize {
        self.max_layers_per_page as usize * self.max_pages as usize
    }
}

fn texture_ref_from_linear_index(
    index: usize,
    limits: AnimationLimits,
) -> Result<TextureRef, AssetError> {
    let limits = limits.validate()?;
    if index >= limits.capacity() {
        return Err(AssetError::TooManyAnimationTexturePages {
            required_layers: index.saturating_add(1),
            max_layers_per_page: limits.max_layers_per_page,
            max_pages: limits.max_pages,
        });
    }
    let page = index / limits.max_layers_per_page as usize;
    let layer = index % limits.max_layers_per_page as usize;
    TextureRef::new(page as u32, layer as u32)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DecodedImage {
    pub source_path: Box<str>,
    pub width: u32,
    pub height: u32,
    pub rgba8: Box<[u8]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AnimationLayer {
    pub mips: Box<[TextureMip]>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AnimationDescriptor {
    pub source_path: Box<str>,
    pub atlas_tile: Box<str>,
    pub ticks_per_frame: u32,
    pub atlas_index: u32,
    pub atlas_tile_variant: u32,
    pub replicate: u32,
    pub blend_frames: bool,
    pub frame_start: u32,
    pub frame_count: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct AnimationPlan {
    pub animations: Box<[AnimationDescriptor]>,
    pub frames: Box<[TextureRef]>,
    pub layers: Box<[AnimationLayer]>,
    pub static_refs: BTreeMap<Box<str>, TextureRef>,
    pub strip_first_refs: BTreeMap<Box<str>, TextureRef>,
    limits: AnimationLimits,
}

impl AnimationPlan {
    #[cfg(test)]
    pub(crate) fn timeline(&self, animation: &AnimationDescriptor) -> Option<&[TextureRef]> {
        let start = animation.frame_start as usize;
        let end = start.checked_add(animation.frame_count as usize)?;
        self.frames.get(start..end)
    }

    #[cfg(test)]
    pub(crate) fn layer(&self, texture: TextureRef) -> Option<&AnimationLayer> {
        if texture.raw() & !(TEXTURE_PAGE_BIT | TEXTURE_LAYER_MASK) != 0 {
            return None;
        }
        let index = texture.page() as usize * self.limits.max_layers_per_page as usize
            + texture.layer() as usize;
        self.layers.get(index)
    }
}

struct LayerDeduper {
    limits: AnimationLimits,
    layers: Vec<AnimationLayer>,
    candidates: HashMap<[u8; 32], Vec<usize>>,
}

impl LayerDeduper {
    fn new(limits: AnimationLimits) -> Result<Self, AssetError> {
        Ok(Self {
            limits: limits.validate()?,
            layers: Vec::new(),
            candidates: HashMap::new(),
        })
    }

    fn add(&mut self, mips: Box<[TextureMip]>) -> Result<TextureRef, AssetError> {
        let digest = mip_digest(&mips);
        if let Some(index) = self.candidates.get(&digest).and_then(|candidates| {
            candidates
                .iter()
                .copied()
                .find(|&index| self.layers[index].mips == mips)
        }) {
            return texture_ref_from_linear_index(index, self.limits);
        }
        let index = self.layers.len();
        let texture = texture_ref_from_linear_index(index, self.limits)?;
        self.layers.push(AnimationLayer { mips });
        self.candidates.entry(digest).or_default().push(index);
        Ok(texture)
    }
}

fn mip_digest(mips: &[TextureMip]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update((mips.len() as u64).to_le_bytes());
    for mip in mips {
        hash.update(mip.size.to_le_bytes());
        hash.update((mip.rgba8.len() as u64).to_le_bytes());
        hash.update(&mip.rgba8);
    }
    hash.finalize().into()
}

/// Compiles every flipbook of `pack` with no overlay masks.
#[cfg(test)]
pub(crate) fn compile_animation_plan(
    pack: &PackSources,
    decoded_images: &[DecodedImage],
    limits: AnimationLimits,
) -> Result<AnimationPlan, AssetError> {
    compile_animation_plan_selected(pack, decoded_images, limits, None, &BTreeSet::new())
}

/// `overlay_mask_sources` are sampled with alpha as a tint weight rather than coverage.
pub(crate) fn compile_animation_plan_selected(
    pack: &PackSources,
    decoded_images: &[DecodedImage],
    limits: AnimationLimits,
    selected_atlas_tiles: Option<&BTreeSet<Box<str>>>,
    overlay_mask_sources: &BTreeSet<Box<str>>,
) -> Result<AnimationPlan, AssetError> {
    let limits = limits.validate()?;
    let mut decoded = BTreeMap::<Box<str>, &DecodedImage>::new();
    for image in decoded_images {
        validate_decoded_image(image)?;
        if decoded.insert(image.source_path.clone(), image).is_some() {
            return Err(AssetError::DuplicateDecodedTexture {
                source_path: image.source_path.clone(),
            });
        }
    }
    let selected_flipbooks = pack
        .flipbooks
        .iter()
        .filter(|flipbook| {
            selected_atlas_tiles.is_none_or(|selected| selected.contains(&flipbook.atlas_tile))
        })
        .collect::<Vec<_>>();
    // Native flipbooks draw each frame `replicate` times the tile's size, so a replicated source
    // compiles to different tiles than the same strip at replicate one.
    let animation_strips = selected_flipbooks
        .iter()
        .map(|flipbook| (flipbook.texture_path.clone(), flipbook.replicate))
        .collect::<BTreeSet<_>>();
    let animation_sources = animation_strips
        .iter()
        .map(|(source_path, _)| source_path.clone())
        .collect::<BTreeSet<_>>();
    let catalog_static_sources = pack
        .terrain
        .source_paths()
        .map(Box::<str>::from)
        .filter(|source_path| !animation_sources.contains(source_path))
        .collect::<BTreeSet<_>>();
    for source_path in &animation_sources {
        if !decoded.contains_key(source_path) {
            return Err(AssetError::MissingAnimationTexture {
                source_path: source_path.clone(),
            });
        }
    }

    let mut layers = LayerDeduper::new(limits)?;
    let diagnostic = build_texture_mip_chain(diagnostic_pixels())?;
    let diagnostic_ref = layers.add(diagnostic)?;
    debug_assert_eq!((diagnostic_ref.page(), diagnostic_ref.layer()), (0, 0));

    let mut static_refs = BTreeMap::new();
    for source_path in &catalog_static_sources {
        let Some(image) = decoded.get(source_path) else {
            continue;
        };
        if image.width != image.height
            || image.width < assets::TILE_SIZE
            || !image.width.is_power_of_two()
        {
            continue;
        }
        let base = normalize_texture_tile(image.rgba8.clone(), image.width, source_path)?;
        let overlay_mask = overlay_mask_sources.contains(source_path);
        let texture = layers.add(source_mips(base, overlay_mask)?)?;
        static_refs.insert(source_path.clone(), texture);
    }

    let mut physical_by_strip = BTreeMap::<(Box<str>, u32), Box<[TextureRef]>>::new();
    for (source_path, replicate) in &animation_strips {
        let image = decoded
            .get(source_path)
            .expect("animation source presence checked above");
        let frames = slice_frames(image, *replicate)?;
        let overlay_mask = overlay_mask_sources.contains(source_path);
        let mut refs = Vec::with_capacity(frames.len());
        for frame in frames {
            refs.push(layers.add(source_mips(frame, overlay_mask)?)?);
        }
        physical_by_strip.insert((source_path.clone(), *replicate), refs.into_boxed_slice());
    }

    let mut animations = Vec::with_capacity(selected_flipbooks.len());
    let mut timeline_frames = Vec::new();
    for (animation_index, flipbook) in selected_flipbooks.iter().enumerate() {
        let physical = physical_by_strip
            .get(&(flipbook.texture_path.clone(), flipbook.replicate))
            .expect("animation strip was compiled");
        let frame_start =
            u32::try_from(timeline_frames.len()).map_err(|_| AssetError::BlobSizeOverflow {
                section: "animation timeline frame offset",
            })?;
        if flipbook.frames.is_empty() {
            timeline_frames.extend_from_slice(physical);
        } else {
            for &frame in &flipbook.frames {
                let Some(&texture) = physical.get(frame as usize) else {
                    return Err(AssetError::FlipbookFrameOutOfRange {
                        animation: animation_index,
                        frame,
                        physical_frames: physical.len() as u32,
                    });
                };
                timeline_frames.push(texture);
            }
        }
        let frame_count =
            u32::try_from(timeline_frames.len() - frame_start as usize).map_err(|_| {
                AssetError::BlobSizeOverflow {
                    section: "animation timeline frame count",
                }
            })?;
        animations.push(descriptor(flipbook, frame_start, frame_count));
    }

    // A strip compiled at several replicates keeps its lowest replicate's first frame.
    let mut strip_first_refs = BTreeMap::new();
    for ((path, _), frames) in &physical_by_strip {
        if let Some(&frame) = frames.first() {
            strip_first_refs.entry(path.clone()).or_insert(frame);
        }
    }

    Ok(AnimationPlan {
        animations: animations.into_boxed_slice(),
        frames: timeline_frames.into_boxed_slice(),
        layers: layers.layers.into_boxed_slice(),
        static_refs,
        strip_first_refs,
        limits,
    })
}

/// A tint mask keeps opaque RGB under alpha zero, so it takes vanilla's unassociated atlas mips;
/// alpha-weighted mips would turn that RGB black at distance.
fn source_mips(base: Box<[u8]>, overlay_mask: bool) -> Result<Box<[TextureMip]>, AssetError> {
    if overlay_mask {
        assets::build_legacy_terrain_mip_chain(&base, assets::TILE_SIZE)
    } else {
        build_texture_mip_chain(base)
    }
}

fn descriptor(source: &FlipbookSource, frame_start: u32, frame_count: u32) -> AnimationDescriptor {
    AnimationDescriptor {
        source_path: source.texture_path.clone(),
        atlas_tile: source.atlas_tile.clone(),
        ticks_per_frame: source.ticks_per_frame,
        atlas_index: source.atlas_index,
        atlas_tile_variant: source.atlas_tile_variant,
        replicate: source.replicate,
        blend_frames: source.blend_frames,
        frame_start,
        frame_count,
    }
}

fn validate_decoded_image(image: &DecodedImage) -> Result<(), AssetError> {
    let expected = image
        .width
        .checked_mul(image.height)
        .and_then(|pixels| pixels.checked_mul(4))
        .and_then(|bytes| usize::try_from(bytes).ok())
        .ok_or(AssetError::BlobSizeOverflow {
            section: "decoded animation texture",
        })?;
    if image.rgba8.len() != expected {
        return Err(AssetError::AnimationTextureByteLength {
            source_path: image.source_path.clone(),
            actual: image.rgba8.len(),
            expected,
        });
    }
    Ok(())
}

/// Splits a flipbook strip into square frames, each holding what the native atlas tile holds.
/// Native draws a frame `replicate` times the tile's size from its upper-left corner, so the tile
/// shows the frame's upper-left `1 / replicate` square at full resolution.
fn slice_frames(image: &DecodedImage, replicate: u32) -> Result<Vec<Box<[u8]>>, AssetError> {
    let frame_size = image.width.min(image.height);
    let long_side = image.width.max(image.height);
    if frame_size == 0 || !long_side.is_multiple_of(frame_size) {
        return Err(AssetError::AnimationTextureDimensions {
            source_path: image.source_path.clone(),
            width: image.width,
            height: image.height,
            detail: "strip must contain square frames in one horizontal or vertical row".into(),
        });
    }
    let frame_count = long_side / frame_size;
    if frame_count as usize > assets::texture::flipbook::MAX_FLIPBOOK_FRAMES {
        return Err(AssetError::AnimationTextureDimensions {
            source_path: image.source_path.clone(),
            width: image.width,
            height: image.height,
            detail: format!(
                "strip has {frame_count} frames, exceeding {}",
                assets::texture::flipbook::MAX_FLIPBOOK_FRAMES
            )
            .into(),
        });
    }
    let horizontal = image.width > image.height;
    let frame_bytes = (frame_size * frame_size * 4) as usize;
    let mut frames = Vec::with_capacity(frame_count as usize);
    for frame in 0..frame_count {
        let mut pixels = Vec::with_capacity(frame_bytes);
        for row in 0..frame_size {
            let x = if horizontal { frame * frame_size } else { 0 };
            let y = if horizontal {
                row
            } else {
                frame * frame_size + row
            };
            let start = ((y * image.width + x) * 4) as usize;
            let end = start + (frame_size * 4) as usize;
            pixels.extend_from_slice(&image.rgba8[start..end]);
        }
        let (tile, tile_size) = replicated_tile(pixels, frame_size, replicate);
        frames.push(normalize_texture_tile(tile, tile_size, &image.source_path)?);
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use tempfile::TempDir;

    use super::{
        AnimationLimits, DecodedImage, MAX_LAYERS_PER_PAGE, compile_animation_plan,
        texture_ref_from_linear_index,
    };
    use assets::TextureRef;
    use assets::{AssetError, MIP_COUNT, TILE_SIZE};
    use pack_compile_input::read_pack;

    fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create fixture parent");
        }
        fs::write(path, contents).expect("write fixture");
    }

    fn synthetic_pack(
        terrain: &str,
        flipbooks: &str,
    ) -> (TempDir, pack_compile_input::PackSources) {
        let directory = tempfile::tempdir().expect("create pack fixture");
        write(directory.path().join("blocks.json"), "{}");
        write(
            directory.path().join("textures/terrain_texture.json"),
            format!(r#"{{"texture_data":{{{terrain}}}}}"#),
        );
        write(
            directory.path().join("textures/flipbook_textures.json"),
            flipbooks,
        );
        let pack = read_pack(directory.path()).expect("read synthetic pack");
        (directory, pack)
    }

    fn strip(path: &str, horizontal: bool, colours: &[[u8; 4]]) -> DecodedImage {
        let (width, height) = if horizontal {
            (TILE_SIZE * colours.len() as u32, TILE_SIZE)
        } else {
            (TILE_SIZE, TILE_SIZE * colours.len() as u32)
        };
        let mut rgba8 = vec![0; (width * height * 4) as usize];
        for (frame, colour) in colours.iter().copied().enumerate() {
            for y in 0..TILE_SIZE {
                for x in 0..TILE_SIZE {
                    let (target_x, target_y) = if horizontal {
                        (frame as u32 * TILE_SIZE + x, y)
                    } else {
                        (x, frame as u32 * TILE_SIZE + y)
                    };
                    let offset = ((target_y * width + target_x) * 4) as usize;
                    rgba8[offset..offset + 4].copy_from_slice(&colour);
                }
            }
        }
        DecodedImage {
            source_path: path.into(),
            width,
            height,
            rgba8: rgba8.into_boxed_slice(),
        }
    }

    fn limits(layers: u32, pages: u32) -> AnimationLimits {
        AnimationLimits {
            max_layers_per_page: layers,
            max_pages: pages,
        }
    }

    fn first_pixel(plan: &super::AnimationPlan, texture: TextureRef) -> [u8; 4] {
        let layer = plan.layer(texture).expect("referenced layer");
        layer.mips[0].rgba8[..4].try_into().expect("RGBA pixel")
    }

    #[test]
    fn flipbook_vertical_horizontal_order_replication_variants_and_blending() {
        let (_directory, pack) = synthetic_pack(
            r#"
                "vertical":{"textures":"textures/blocks/vertical"},
                "horizontal":{"textures":"textures/blocks/horizontal"}
            "#,
            r#"[
                {
                    "flipbook_texture":"textures/blocks/vertical",
                    "atlas_tile":"vertical",
                    "ticks_per_frame":3,
                    "frames":[1,0,1],
                    "atlas_index":2,
                    "atlas_tile_variant":3,
                    "replicate":2,
                    "blend_frames":true
                },
                {
                    "flipbook_texture":"textures/blocks/horizontal",
                    "atlas_tile":"horizontal"
                }
            ]"#,
        );
        let images = [
            strip(
                "textures/blocks/vertical",
                false,
                &[[200, 10, 20, 255], [20, 200, 30, 255]],
            ),
            strip(
                "textures/blocks/horizontal",
                true,
                &[[30, 40, 200, 255], [220, 210, 20, 255]],
            ),
        ];

        let plan = compile_animation_plan(&pack, &images, limits(16, 2)).expect("compile plan");

        assert_eq!(plan.animations.len(), 2);
        let vertical = &plan.animations[0];
        assert_eq!(vertical.ticks_per_frame, 3);
        assert_eq!(vertical.atlas_index, 2);
        assert_eq!(vertical.atlas_tile_variant, 3);
        assert_eq!(
            vertical.replicate, 2,
            "replication remains spatial metadata"
        );
        assert!(vertical.blend_frames);
        let timeline = plan.timeline(vertical).expect("vertical timeline");
        assert_eq!(
            timeline.len(),
            3,
            "replication must not duplicate timeline frames"
        );
        assert_eq!(first_pixel(&plan, timeline[0]), [20, 200, 30, 255]);
        assert_eq!(first_pixel(&plan, timeline[1]), [200, 10, 20, 255]);
        assert_eq!(timeline[0], timeline[2]);

        let horizontal = &plan.animations[1];
        let timeline = plan.timeline(horizontal).expect("horizontal timeline");
        assert_eq!(timeline.len(), 2);
        assert_eq!(first_pixel(&plan, timeline[0]), [30, 40, 200, 255]);
        assert_eq!(first_pixel(&plan, timeline[1]), [220, 210, 20, 255]);
    }

    /// Native draws a replicated frame across `replicate` tiles from its upper-left corner, so a
    /// 32-pixel water_flow frame at replicate 2 leaves its upper-left 16 pixels in the tile at
    /// full resolution rather than the whole frame shrunk.
    #[test]
    fn replicated_flipbook_frames_keep_their_upper_left_square_at_full_resolution() {
        let (_directory, pack) = synthetic_pack(
            r#""flow":{"textures":"textures/blocks/flow"}"#,
            r#"[{"flipbook_texture":"textures/blocks/flow","atlas_tile":"flow","replicate":2}]"#,
        );
        let size = TILE_SIZE * 2;
        // Each opaque pixel names its own coordinates, so any resampling changes the tile.
        let pixel = |x: u32, y: u32| [x as u8 * 8, y as u8 * 8, 100, 255];
        let rgba8 = (0..size)
            .flat_map(|y| (0..size).flat_map(move |x| pixel(x, y)))
            .collect::<Box<[u8]>>();
        let image = DecodedImage {
            source_path: "textures/blocks/flow".into(),
            width: size,
            height: size,
            rgba8,
        };

        let plan = compile_animation_plan(&pack, &[image], limits(16, 2)).expect("compile plan");

        let frame = plan.frames[plan.animations[0].frame_start as usize];
        let base = &plan.layer(frame).expect("referenced layer").mips[0];
        assert_eq!(base.size, TILE_SIZE);
        let expected = (0..TILE_SIZE)
            .flat_map(|y| (0..TILE_SIZE).flat_map(move |x| pixel(x, y)))
            .collect::<Vec<_>>();
        assert_eq!(&*base.rgba8, &expected[..]);
    }

    /// Cropping a replicated frame must not admit strips whose frames break the tile size contract.
    #[test]
    fn replicated_flipbooks_still_reject_non_power_of_two_frames() {
        let (_directory, pack) = synthetic_pack(
            r#""flow":{"textures":"textures/blocks/flow"}"#,
            r#"[{"flipbook_texture":"textures/blocks/flow","atlas_tile":"flow","replicate":2}]"#,
        );
        let size = TILE_SIZE + TILE_SIZE / 2;
        let image = DecodedImage {
            source_path: "textures/blocks/flow".into(),
            width: size,
            height: size,
            rgba8: vec![255; (size * size * 4) as usize].into_boxed_slice(),
        };

        let error = compile_animation_plan(&pack, &[image], limits(16, 2))
            .expect_err("a 24-pixel frame is not a power of two");
        assert!(matches!(
            error,
            AssetError::AnimationTextureDimensions { .. }
        ));
    }

    #[test]
    fn flipbook_mips_are_generated_per_frame_with_alpha_coverage() {
        let (_directory, pack) = synthetic_pack(
            r#""cutout":{"textures":"textures/blocks/cutout"}"#,
            r#"[{"flipbook_texture":"textures/blocks/cutout","atlas_tile":"cutout"}]"#,
        );
        let mut pixels = vec![[0, 0, 0, 0]; (TILE_SIZE * TILE_SIZE) as usize];
        for (index, pixel) in pixels.iter_mut().enumerate().step_by(2) {
            *pixel = [255, 255, 255, 255];
            assert_eq!(index % 2, 0);
        }
        let image = DecodedImage {
            source_path: "textures/blocks/cutout".into(),
            width: TILE_SIZE,
            height: TILE_SIZE,
            rgba8: pixels
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .into_boxed_slice(),
        };

        let plan = compile_animation_plan(&pack, &[image], limits(16, 2)).expect("compile plan");
        let texture = plan.frames[0];
        let layer = plan.layer(texture).expect("animation layer");
        assert_eq!(layer.mips.len(), MIP_COUNT as usize);
        assert_eq!(
            layer.mips.iter().map(|mip| mip.size).collect::<Vec<_>>(),
            [16, 8, 4, 2, 1]
        );
        assert!(
            layer.mips.last().expect("1x1 mip").rgba8[3] >= 128,
            "coverage correction must not erase a half-covered frame"
        );
    }

    #[test]
    fn flipbook_deduplicates_byte_identical_complete_mip_chains() {
        let (_directory, pack) = synthetic_pack(
            r#""same":{"textures":"textures/blocks/same"}"#,
            r#"[{"flipbook_texture":"textures/blocks/same","atlas_tile":"same"}]"#,
        );
        let image = strip(
            "textures/blocks/same",
            false,
            &[[80, 90, 100, 255], [80, 90, 100, 255]],
        );

        let plan = compile_animation_plan(&pack, &[image], limits(16, 2)).expect("compile plan");

        assert_eq!(plan.frames.len(), 2);
        assert_eq!(plan.frames[0], plan.frames[1]);
        assert_eq!(plan.layers.len(), 2, "diagnostic + one frame");
    }

    #[test]
    fn flipbook_rejects_physical_frame_index_out_of_range() {
        let (_directory, pack) = synthetic_pack(
            r#""short":{"textures":"textures/blocks/short"}"#,
            r#"[{
                "flipbook_texture":"textures/blocks/short",
                "atlas_tile":"short",
                "frames":[0,2]
            }]"#,
        );
        let image = strip(
            "textures/blocks/short",
            false,
            &[[1, 2, 3, 255], [4, 5, 6, 255]],
        );

        let error = compile_animation_plan(&pack, &[image], limits(16, 2))
            .expect_err("frame 2 is outside a two-frame strip");
        assert!(matches!(
            error,
            AssetError::FlipbookFrameOutOfRange {
                animation: 0,
                frame: 2,
                physical_frames: 2
            }
        ));
    }

    /// A flipbook whose strip was not decoded fails the plan instead of dropping the animation.
    #[test]
    fn flipbook_rejects_a_missing_strip() {
        let (_directory, pack) = synthetic_pack(
            r#""animated":{"textures":"textures/blocks/missing_strip"}"#,
            r#"[{"flipbook_texture":"textures/blocks/missing_strip","atlas_tile":"animated"}]"#,
        );

        let error = compile_animation_plan(&pack, &[], limits(16, 2))
            .expect_err("a missing physical animation strip must fail closed");
        assert!(matches!(
            error,
            AssetError::MissingAnimationTexture { ref source_path }
                if source_path.as_ref() == "textures/blocks/missing_strip"
        ));
    }

    #[test]
    fn texture_page_ref_encodes_page_and_layer_and_rolls_at_the_page_budget() {
        let page = MAX_LAYERS_PER_PAGE;
        let limits = limits(page, 2);
        let last_first_page =
            texture_ref_from_linear_index(page as usize - 1, limits).expect("page zero");
        let first_second_page =
            texture_ref_from_linear_index(page as usize, limits).expect("page one");

        assert_eq!(
            (last_first_page.page(), last_first_page.layer()),
            (0, page - 1)
        );
        assert_eq!(last_first_page.raw(), page - 1);
        assert_eq!(
            (first_second_page.page(), first_second_page.layer()),
            (1, 0)
        );
        assert_eq!(first_second_page.raw(), 1_u32 << assets::TEXTURE_PAGE_SHIFT);
        assert!(texture_ref_from_linear_index(2 * page as usize, limits).is_err());
    }

    #[test]
    fn texture_page_sequences_can_remain_on_or_cross_pages() {
        let (_directory, pack) = synthetic_pack(
            r#""animated":{"textures":"textures/blocks/animated"}"#,
            r#"[{"flipbook_texture":"textures/blocks/animated","atlas_tile":"animated"}]"#,
        );
        let image = strip(
            "textures/blocks/animated",
            false,
            &[[1, 10, 20, 255], [2, 20, 30, 255], [3, 30, 40, 255]],
        );

        let same_page = compile_animation_plan(&pack, std::slice::from_ref(&image), limits(4, 2))
            .expect("same-page plan");
        assert!(same_page.frames.iter().all(|texture| texture.page() == 0));

        let cross_page =
            compile_animation_plan(&pack, &[image], limits(2, 2)).expect("cross-page plan");
        assert_eq!(
            cross_page
                .frames
                .iter()
                .map(|texture| (texture.page(), texture.layer()))
                .collect::<Vec<_>>(),
            [(0, 1), (1, 0), (1, 1)]
        );
    }

    #[test]
    fn texture_page_rejects_a_required_third_page() {
        let (_directory, pack) = synthetic_pack(
            r#""animated":{"textures":"textures/blocks/animated"}"#,
            r#"[{"flipbook_texture":"textures/blocks/animated","atlas_tile":"animated"}]"#,
        );
        let image = strip(
            "textures/blocks/animated",
            false,
            &[
                [1, 1, 1, 255],
                [2, 2, 2, 255],
                [3, 3, 3, 255],
                [4, 4, 4, 255],
            ],
        );

        let error = compile_animation_plan(&pack, &[image], limits(2, 2))
            .expect_err("diagnostic plus four frames require a third page");
        assert!(matches!(
            error,
            AssetError::TooManyAnimationTexturePages {
                required_layers: 5,
                max_layers_per_page: 2,
                max_pages: 2
            }
        ));
    }
}
