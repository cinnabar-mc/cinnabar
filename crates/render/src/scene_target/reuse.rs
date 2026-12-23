//! Single-sample scenes draw into Bevy's main texture itself where no pass needs a second one.

use super::SceneTarget;
use bevy::{
    anti_alias::smaa::Smaa,
    ecs::query::Has,
    render::{
        render_resource::{
            Texture, TextureFormat, TextureUsages, TextureView, TextureViewDescriptor,
        },
        renderer::RenderContext,
        view::ViewTarget,
    },
};
use render_scene::{CameraMotionBlur, EnhancedRendering};
use wgpu::DownlevelFlags;

/// Effects that sample the resolved scene while drawing into scene colour, or clear scene colour
/// after resolving it. A view with any of them keeps scene colour of its own.
pub(super) type SeparateColourEffects = (Has<Smaa>, Has<CameraMotionBlur>, Has<EnhancedRendering>);

/// One of Bevy's two main textures, with the encoded view that Bevy does not create.
#[derive(Clone)]
pub(super) struct MainColour {
    texture: Texture,
    linear: TextureView,
    encoded: TextureView,
}

impl MainColour {
    fn new(texture: &Texture, linear: &TextureView) -> Self {
        Self {
            texture: texture.clone(),
            linear: linear.clone(),
            encoded: texture.create_view(&TextureViewDescriptor {
                format: Some(texture.format().remove_srgb_suffix()),
                ..Default::default()
            }),
        }
    }
}

/// Whether `target`'s scene may draw into its main texture. The format, `flags` and transient
/// conditions are those under which Bevy lets an sRGB main texture have an encoded view; the copy
/// usages let the scene follow a main texture that post-processing swapped mid-frame.
pub(super) fn allowed(
    target: &ViewTarget,
    flags: DownlevelFlags,
    samples: u32,
    effects: (bool, bool, bool),
) -> bool {
    let usage = target.main_texture().usage();
    samples == 1
        && effects == (false, false, false)
        && matches!(
            target.main_texture_format(),
            TextureFormat::Rgba8UnormSrgb | TextureFormat::Bgra8UnormSrgb
        )
        && flags.contains(DownlevelFlags::VIEW_FORMATS)
        && !usage.contains(TextureUsages::TRANSIENT_ATTACHMENT)
        && usage.contains(TextureUsages::COPY_SRC | TextureUsages::COPY_DST)
}

impl SceneTarget {
    /// Scene colour that is `target`'s current main texture; allocates no texture.
    pub(super) fn in_main(target: &ViewTarget) -> Self {
        let main = [
            MainColour::new(target.main_texture(), target.main_texture_view()),
            MainColour::new(
                target.main_texture_other(),
                target.main_texture_other_view(),
            ),
        ];
        let MainColour {
            texture,
            linear,
            encoded,
        } = main[0].clone();
        Self {
            texture,
            encoded,
            linear,
            format: target.main_texture_format(),
            main: Some(main),
            resolved: Default::default(),
            skipped_clear: Default::default(),
            pending: Default::default(),
        }
    }

    /// Points a scene that draws into Bevy's main textures at this frame's current one, keeping
    /// both encoded views. `false` when either texture is not one it holds views of.
    pub(super) fn follow_main(&mut self, target: &ViewTarget) -> bool {
        let Some(main) = &self.main else {
            return false;
        };
        let find = |texture: &Texture| {
            main.iter()
                .find(|colour| colour.texture.id() == texture.id())
        };
        let (Some(current), Some(_)) = (
            find(target.main_texture()),
            find(target.main_texture_other()),
        ) else {
            return false;
        };
        if self.texture.id() != current.texture.id() {
            let MainColour {
                texture,
                linear,
                encoded,
            } = current.clone();
            self.texture = texture;
            self.linear = linear;
            self.encoded = encoded;
        }
        true
    }

    /// Whether scene colour is `target`'s current main texture. A post-process write earlier in
    /// the frame makes the other texture current, so this holds only until the next one.
    pub(crate) fn is_main_texture(&self, target: &ViewTarget) -> bool {
        self.texture.id() == target.main_texture().id()
    }

    /// Copies single-sample scene colour to the main texture unless it already is that texture.
    pub(crate) fn copy_to_main(&self, context: &mut RenderContext, target: &ViewTarget) {
        if !self.is_main_texture(target) {
            context.command_encoder().copy_texture_to_texture(
                self.texture.as_image_copy(),
                target.main_texture().as_image_copy(),
                self.texture.size(),
            );
        }
    }

    /// Copies the main texture to single-sample scene colour unless they are the same texture.
    pub(crate) fn copy_from_main(&self, context: &mut RenderContext, target: &ViewTarget) {
        if !self.is_main_texture(target) {
            context.command_encoder().copy_texture_to_texture(
                target.main_texture().as_image_copy(),
                self.texture.as_image_copy(),
                self.texture.size(),
            );
        }
    }
}
