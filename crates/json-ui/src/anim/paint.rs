//! What animations do to one draw at paint time: the animated controls that
//! write its properties, fade it through `propagate_alpha`, or move it with
//! their offset and size, and the draw they produce under an [`Animator`].

use std::collections::BTreeMap;
use std::sync::Arc;

use super::def::{AnimGraph, AnimKind};
use super::runtime::{Animator, Written};
use crate::emit::{Draw, DrawNode, RectOut, UvRect};
use crate::layout::Rect;
use crate::sidecar::TextureSource;

impl Written {
    /// The sprite tint consumed by paint and by replay's visible-change test.
    pub(super) fn sprite_color(&self) -> Option<[u8; 4]> {
        self.color
            .map(|color| color.map(|channel| (channel.clamp(0.0, 1.0) * 255.0).round() as u8))
    }
}

/// Flip-book frames sit this far inside their cell, in texture pixels.
const FRAME_INSET: f32 = 0.00390625;
/// And are this much smaller than it.
const FRAME_SHRINK: f32 = -0.0078125;

/// Where a control's `size` or `offset` animation is applied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Motion {
    /// Nowhere: nothing animates it, or a stack or grid ignores the offset.
    #[default]
    Still,
    /// At paint: a widget, the pointer or an anchored offset owns the placement.
    Paint,
    /// At paint, unless the screen samples its animations before layout.
    Placeable,
    /// In the layout this control came from.
    Layout,
}

impl Motion {
    fn painted(self) -> bool {
        matches!(self, Self::Paint | Self::Placeable)
    }
}

/// One animated control as laid out.
#[derive(Clone, Debug, PartialEq)]
pub struct ControlAnims {
    /// Layout key: the component's identity in an [`Animator`].
    pub key: String,
    /// Its animations, offset and size ends in pixels.
    pub graph: AnimGraph,
    pub rest_alpha: f32,
    pub rest_offset: [f32; 2],
    /// Static rect `[x, y, w, h]` and `anchor_to` fraction, which a size animation keeps.
    pub rect: [f64; 4],
    pub anchor: [f64; 2],
    /// Caller creation time of the nearest factory instance, or a clock naming it.
    pub born: Option<f64>,
    pub clock: Option<String>,
    pub disable_fast_forward: bool,
    pub reset_name: Option<String>,
    /// Sprite animations (clip, color, uv) only run on a control with a sprite.
    pub has_sprite: bool,
    /// The control's texture, which must load before `wait_until_rendered` and flip-book
    /// nodes start.
    pub render_texture: Option<String>,
    pub size_motion: Motion,
    pub offset_motion: Motion,
}

impl ControlAnims {
    fn motions(&self) -> [Motion; 2] {
        [self.size_motion, self.offset_motion]
    }

    /// Whether layout may apply its size or offset animation.
    pub(crate) fn placeable(&self) -> bool {
        self.motions().contains(&Motion::Placeable)
    }

    /// Whether the layout it came from applied its size or offset animation.
    pub(crate) fn laid_out(&self) -> bool {
        self.motions().contains(&Motion::Layout)
    }

    /// Whether paint must move the control, so layout cannot place what it holds.
    pub(crate) fn paint_only(&self) -> bool {
        self.motions().contains(&Motion::Paint)
    }

    /// Whether a draw still applies this control's animated dimensions or offset.
    pub(super) fn moves_at_paint(&self) -> bool {
        self.motions().into_iter().any(Motion::painted)
    }

    /// Whether `other` runs the same animations, whatever their pixel ends.
    pub(crate) fn same_program(&self, other: &ControlAnims) -> bool {
        let graph = (&self.graph, &other.graph);
        graph.0.heads == graph.1.heads
            && graph.0.nodes.len() == graph.1.nodes.len()
            && graph.0.nodes.iter().zip(&graph.1.nodes).all(|(a, b)| {
                a.kind == b.kind
                    && a.duration == b.duration
                    && a.next == b.next
                    && a.play_event == b.play_event
                    && a.reset_event == b.reset_event
            })
    }

    /// The key of this control or the nearest ancestor named `name`.
    pub(crate) fn ancestor_key(&self, name: &str) -> Option<&str> {
        let mut end = self.key.len();
        while end > 0 {
            let start = self.key[..end].rfind('/')?;
            let segment = &self.key[start + 1..end];
            let bare = segment.split('[').next().unwrap_or(segment);
            if bare == name {
                return Some(&self.key[..end]);
            }
            end = start;
        }
        None
    }

    pub(crate) fn writes(&self, kind: AnimKind) -> bool {
        self.graph.writes(kind)
    }

    /// Whether its descendants' draws must sample its size and offset animations. Those layout
    /// applied need no paint, but their draws still request the texture the animations wait for.
    pub(crate) fn moves_draws(&self) -> bool {
        let motions = self.motions();
        self.graph.moves()
            && (!motions.contains(&Motion::Layout)
                || self.moves_at_paint()
                || self.render_texture.is_some())
    }
}

/// The animations reaching one draw.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeAnim {
    /// The drawn control's own animations (colour, uv, clip).
    pub own: Option<Arc<ControlAnims>>,
    /// Controls whose animated alpha multiplies the draw, itself included.
    pub alpha: Vec<Arc<ControlAnims>>,
    /// Product of the static alphas of the other contributors.
    pub alpha_static: f32,
    /// Offset/size animations moving the draw, and its clip, outermost first.
    pub movers: Vec<Arc<ControlAnims>>,
    pub clip_movers: Vec<Arc<ControlAnims>>,
    /// Static sprite uv origin and size in texture pixels.
    pub uv_rest: [f32; 2],
    pub uv_size_rest: Option<[f32; 2]>,
    /// `clip_direction` when a clip animation crops the draw at paint time.
    pub clip_direction: Option<String>,
    /// The static clip ratio a clip animation replaces.
    pub clip_rest: f32,
    /// The Cinnabar paint transform from layout to painted coordinates.
    pub transform: Option<crate::transform::Affine>,
    /// The Cinnabar filtered subtree this draw paints into.
    pub filter: Option<std::sync::Arc<crate::filter::FilterGroup>>,
}

impl NodeAnim {
    /// The control's own animations when layout may apply them: paint moves nothing it sits in.
    pub(crate) fn placeable(&self) -> Option<&Arc<ControlAnims>> {
        self.own.as_ref().filter(|own| {
            own.placeable()
                && self
                    .movers
                    .iter()
                    .all(|mover| Arc::ptr_eq(mover, own) || !mover.paint_only())
        })
    }
}

/// A draw as its animations leave it at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Animated {
    pub dest: RectOut,
    /// Animated whole-image bounds shared by the pieces of a sliced sprite.
    pub slice: Option<RectOut>,
    pub clip: RectOut,
    pub opacity: f32,
    /// A replacement sprite colour, from a colour animation.
    pub color: Option<[u8; 4]>,
    /// A replacement sprite uv rect, from uv or flip-book animations or a clip crop.
    pub uv: Option<UvRect>,
    /// Tile coordinates after clipping; source UV animations remain independent.
    pub repeat: Option<crate::SpriteRepeat>,
    /// Removed by `destroy_at_end`.
    pub hidden: bool,
    /// The paint transform mapping `dest` to painted coordinates; `clip` is already painted.
    pub transform: Option<crate::transform::Affine>,
}

impl DrawNode {
    /// This draw under `animator` at `now`; `clocks` hold creation times that
    /// factory clocks name, `textures` sizes flip-book frames and holds render-waiting
    /// animations while their image loads.
    pub fn animate(
        &self,
        animator: &mut Animator,
        now: f64,
        clocks: Option<&BTreeMap<String, f64>>,
        textures: Option<&dyn TextureSource>,
    ) -> Animated {
        let mut out = Animated {
            dest: self.dest,
            slice: match &self.draw {
                Draw::Sprite {
                    slice: Some(parent),
                    ..
                } => Some(RectOut {
                    x: self.dest.x + parent.x,
                    y: self.dest.y + parent.y,
                    w: parent.w,
                    h: parent.h,
                }),
                _ => None,
            },
            clip: self.clip,
            opacity: self.alpha,
            color: None,
            uv: None,
            repeat: match &self.draw {
                Draw::Sprite { repeat, .. } => *repeat,
                _ => None,
            },
            hidden: false,
            transform: None,
        };
        if animator.hides(&self.key, clocks) {
            out.hidden = true;
            return out;
        }
        let Some(anim) = &self.anim else {
            return out;
        };
        out.transform = anim.transform;
        // A static zero in the inherited product masks even a live fade. Keep its clock and
        // events ticking, but leave motion affecting layout or hit regions to the usual path.
        let masked = anim.alpha_static == 0.0
            && anim.movers.is_empty()
            && anim.clip_movers.is_empty()
            && anim.alpha.iter().all(|control| !control.graph.moves());
        let quiet = animator.set_quiet(masked);
        out.opacity = anim
            .alpha
            .iter()
            .fold(anim.alpha_static, |opacity, control| {
                let written = animator.sample_loaded(control, now, clocks, textures);
                opacity * written.alpha.unwrap_or(control.rest_alpha)
            });
        // A draw its settled alphas leave at zero paints nothing whatever its other animations
        // write; they still tick, but a recorded paint is not changing with them.
        let unseen = masked
            || out.opacity <= 0.0
                && anim
                    .alpha
                    .iter()
                    .all(|control| !animator.playing(&control.key));
        if let Some(own) = &anim.own {
            // The alpha samples above already wake the draw when it reappears.
            // Keep an invisible sprite's cells ticking without replaying for UV changes.
            animator.set_quiet(unseen || (out.opacity <= 0.0 && !own.graph.moves()));
            let written = animator.sample_loaded(own, now, clocks, textures);
            if let Draw::Sprite { texture, uv, .. } = &self.draw {
                // Artwork that finished after layout starts here; its rect is right next frame.
                out.hidden = animator.outran_layout(own);
                out.color = written.sprite_color();
                let mut written = written;
                let sheet = own
                    .writes(AnimKind::Aseprite)
                    .then(|| textures?.aseprite_sheet(texture))
                    .flatten();
                if let Some(ms) = written.aseprite_ms {
                    written.uv = Some(match &sheet {
                        Some(sheet) => {
                            let origin = aseprite_origin(&sheet.frames, ms);
                            animator.note_sheet(own, sheet, origin);
                            origin
                        }
                        None => [0.0, 0.0],
                    });
                }
                // Only a uv or flip-book write reads the texture's size; others keep the uv.
                let uv = if written.uv.is_some() || written.flip.is_some() {
                    let meta = textures.and_then(|source| source.texture(texture));
                    // Aseprite frames address the image's own pixels, whatever its `base_size`.
                    let size = meta.map(|meta| {
                        if sheet.is_some() {
                            meta.pixels
                        } else {
                            meta.base_size
                        }
                    });
                    let authored = sheet.as_ref().map_or([0.0; 2], |sheet| sheet.size);
                    sprite_uv(anim, &written, *uv, size, authored)
                } else {
                    *uv
                };
                let (dest, uv) = if let Some(mut repeat) = out.repeat {
                    let (dest, coords) = clip_crop(anim, own, &written, self.dest, repeat.uv);
                    repeat.uv = coords;
                    out.repeat = Some(repeat);
                    (dest, uv)
                } else {
                    clip_crop(anim, own, &written, self.dest, uv)
                };
                out.dest = dest;
                out.uv = Some(uv);
            }
        }
        animator.set_quiet(unseen);
        for mover in anim.movers.iter().rev() {
            let written = animator.sample_loaded(mover, now, clocks, textures);
            out.dest = moved(mover, &written, out.dest);
            out.slice = out.slice.map(|parent| moved(mover, &written, parent));
        }
        for mover in anim.clip_movers.iter().rev() {
            let written = animator.sample_loaded(mover, now, clocks, textures);
            out.clip = moved(mover, &written, out.clip);
        }
        animator.set_quiet(quiet);
        if masked {
            return out;
        }
        animator.note_fade(anim, self.tint_alpha(out.color), out.opacity);
        out
    }

    /// A sprite's sampled color replaces its authored tint. Custom renderers
    /// own their colors and receive only the control opacity here.
    fn tint_alpha(&self, sampled: Option<[u8; 4]>) -> Option<u8> {
        match &self.draw {
            Draw::Text { color, .. } | Draw::Solid { color } => Some(color[3]),
            Draw::Sprite { color, .. } => Some(sampled.unwrap_or(*color)[3]),
            Draw::Custom { .. } => None,
        }
    }

    /// Whether a static draw paints any alpha at its authored opacity.
    pub fn paints_static(&self) -> bool {
        in_clip(self.dest, self.clip, None) && self.paints(self.alpha, None)
    }

    fn paints(&self, opacity: f32, sampled: Option<[u8; 4]>) -> bool {
        self.tint_alpha(sampled).map_or(opacity > 0.0, |alpha| {
            super::fade::painted(alpha, opacity).is_some_and(|alpha| alpha != 0)
        })
    }

    /// Whether this draw shows at `now` or has yet to fade in, once every draw that may remove it
    /// was sampled: not after an animation destroyed it or left it transparent.
    pub fn lasts(
        &self,
        animator: &mut Animator,
        now: f64,
        clocks: Option<&BTreeMap<String, f64>>,
    ) -> bool {
        let drawn = self.animate(animator, now, clocks, None);
        !drawn.hidden
            && in_clip(drawn.dest, drawn.clip, drawn.transform)
            && !animator.is_destroyed(&self.key)
            && (self.paints(drawn.opacity, drawn.color)
                || self
                    .anim
                    .as_ref()
                    .is_some_and(|anim| self.paints(animator.fade_opacity(anim), drawn.color)))
    }
}

/// Animated geometry can survive emission outside its clip. Intersect in
/// screen space after applying both the current motion and the paint transform.
fn in_clip(dest: RectOut, clip: RectOut, transform: Option<crate::transform::Affine>) -> bool {
    if dest.w <= 0.0 || dest.h <= 0.0 || clip.w <= 0.0 || clip.h <= 0.0 {
        return false;
    }
    let bounds = Rect::new(dest.x, dest.y, dest.w, dest.h);
    let painted = transform.map_or(bounds, |t| t.bounds(bounds));
    let visible = painted.intersect(Rect::new(clip.x, clip.y, clip.w, clip.h));
    visible.w > 0.0 && visible.h > 0.0
}

/// The sprite's uv rect once uv or flip-book animations have written it. As in
/// vanilla, a nonzero `authored` sheet size rescales `uv_size` but never the origin.
fn sprite_uv(
    anim: &NodeAnim,
    written: &Written,
    uv: UvRect,
    base: Option<[f64; 2]>,
    authored: [f32; 2],
) -> UvRect {
    let Some([width, height]) = base.map(|size| size.map(|axis| axis as f32)) else {
        return uv;
    };
    if width <= 0.0 || height <= 0.0 {
        return uv;
    }
    let mut origin = written.uv.unwrap_or(anim.uv_rest);
    let mut size = anim.uv_size_rest.map_or([width, height], |size| {
        std::array::from_fn(|axis| {
            if authored[axis] > 0.0 {
                size[axis] * ([width, height][axis] / authored[axis])
            } else {
                size[axis]
            }
        })
    });
    if written.uv.is_none() && written.flip.is_none() {
        return uv;
    }
    if let Some(flip) = written.flip {
        let axis = usize::from(flip.vertical);
        let extent = [width, height][axis];
        let step = if flip.count > 0 {
            extent / flip.count as f32
        } else {
            0.0
        };
        origin = [0.0, 0.0];
        origin[axis] = flip.frame * step + FRAME_INSET;
        size[axis] = step + FRAME_SHRINK;
    }
    UvRect {
        u0: origin[0] / width,
        v0: origin[1] / height,
        u1: (origin[0] + size[0]) / width,
        v1: (origin[1] + size[1]) / height,
    }
}

/// Aseprite flipbook timing: the frame whose span holds `ms` into the loop.
pub(super) fn aseprite_origin(frames: &[crate::sidecar::AsepriteFrame], ms: i64) -> [f32; 2] {
    let total: i64 = frames.iter().map(|frame| frame.duration_ms).sum();
    if total == 0 {
        return [0.0, 0.0];
    }
    let mut left = ms % total;
    for frame in frames {
        if left < frame.duration_ms {
            return [frame.x as f32, frame.y as f32];
        }
        left -= frame.duration_ms;
    }
    [0.0, 0.0]
}

/// A clip animation's crop of the draw, in its static frame.
fn clip_crop(
    anim: &NodeAnim,
    own: &ControlAnims,
    written: &Written,
    dest: RectOut,
    uv: UvRect,
) -> (RectOut, UvRect) {
    let Some(direction) = &anim.clip_direction else {
        return (dest, uv);
    };
    let ratio = written.clip.unwrap_or(anim.clip_rest);
    let [x, y, w, h] = own.rect;
    let visible = crate::sprite::clip_visible(Rect::new(x, y, w, h), ratio, direction);
    let rect = Rect::new(dest.x, dest.y, dest.w, dest.h);
    match crate::sprite::crop(rect, uv, visible) {
        Some((kept, uv)) => (kept.into(), uv),
        None => (
            RectOut {
                w: 0.0,
                h: 0.0,
                ..dest
            },
            uv,
        ),
    }
}

/// `rect` moved by `mover`'s written offset and size, less what layout already applied.
pub(super) fn moved(mover: &ControlAnims, written: &Written, rect: RectOut) -> RectOut {
    let mut rect = rect;
    if let Some(size) = written.size.filter(|_| mover.size_motion.painted()) {
        let [x, y, w, h] = mover.rect;
        let size = size.map(f64::from);
        let origin = [
            x + mover.anchor[0] * (w - size[0]),
            y + mover.anchor[1] * (h - size[1]),
        ];
        let scale = [
            if w > 0.0 { size[0] / w } else { 0.0 },
            if h > 0.0 { size[1] / h } else { 0.0 },
        ];
        rect = RectOut {
            x: origin[0] + (rect.x - x) * scale[0],
            y: origin[1] + (rect.y - y) * scale[1],
            w: rect.w * scale[0],
            h: rect.h * scale[1],
        };
    }
    if let Some(offset) = written.offset.filter(|_| mover.offset_motion.painted()) {
        rect.x += f64::from(offset[0] - mover.rest_offset[0]);
        rect.y += f64::from(offset[1] - mover.rest_offset[1]);
    }
    rect
}
