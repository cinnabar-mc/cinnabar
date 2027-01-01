//! The HUD's native renderers: the `custom` controls `hud_screen.json` places
//! (hearts, armor, hunger, bubbles, mount hearts and jump bar, hotbar slot art,
//! status effects, the crosshair) draw at their control's position, as the
//! client's renderers do, so a pack that moves the control moves the art; the
//! vignette covers the window instead. What each draws is captured once per
//! frame into [`HudPaint`]; hunger motion is updated per control when painted.
//! Native cells obey the control's inherited clip and viewport.

use std::{cell::RefCell, collections::BTreeMap, ops::Range};

use serde_json::Value;
use ui::UiVisual;

use ui_engine::engine::{
    Canvas,
    screen::{CustomDraw, CustomRenderer, PaintError},
};

mod hunger_animation;
mod locator;
pub use locator::{LocatorMarker, LocatorPaint, LocatorView};
mod mob_effects;
mod status;
mod status_motion;
pub mod vignette;
pub use hunger_animation::HungerAnimation;
pub use mob_effects::{EffectIcon, MobEffects};
pub use status::{
    COLUMN_FIRST_RISE, COLUMN_PITCH, HEART_COLUMNS, HEART_ROW_PITCH, HeartPaint, HungerPaint,
};

/// The pack's standalone crosshair art, used ahead of the HUD icons sheet.
pub const CROSSHAIR_TEXTURE: &str = "textures/ui/cross_hair";
/// The standalone crosshair's side in GUI px.
pub const CROSSHAIR_SIDE: f32 = 16.0;
const MOUNT_JUMP_TEXTURES: [&str; 2] = [
    "textures/ui/horse_jump_empty",
    "textures/ui/horse_jump_full",
];
/// The built-in Java pack's vertical stamina bar.
pub const STAMINA_RENDERER: &str = "stamina_renderer";
/// Ender purple of the stamina bar's whole track.
const STAMINA_TRACK: [u8; 4] = [176, 84, 255, 255];
/// Near-black of the stamina bar's filled progress.
const STAMINA_PROGRESS: [u8; 4] = [8, 8, 12, 255];
pub const HUNGER_RENDERER: &str = "hunger_renderer";
/// Vanilla's status effect column.
pub const MOB_EFFECTS_RENDERER: &str = "mob_effects_renderer";
/// The built-in Java pack's effect rows.
pub const JAVA_MOB_EFFECTS_RENDERER: &str = "java_mob_effects_renderer";
/// The crosshair overlay's cursor.
pub const CURSOR_RENDERER: &str = "cursor_renderer";
/// The server-restylable locator control.
pub const LOCATOR_RENDERER: &str = json_ui::vanilla::Renderer::LocatorBar.as_str();

/// One sprite a renderer draws, relative to its control's origin, in GUI px.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub at: [f32; 2],
    pub size: [f32; 2],
    /// A `textures/ui/...` path, which a server pack may replace.
    pub texture: &'static str,
    /// Tried before `texture` (hardcore hearts), when the pack holds it.
    pub preferred: Option<&'static str>,
    pub alpha: u8,
    /// Straight RGB multiplier for cosmetic overlays; ordinary native cells are white.
    pub tint: [u8; 3],
}

impl Cell {
    pub fn icon(at: [f32; 2], texture: &'static str) -> Self {
        Self {
            at,
            size: [9.0, 9.0],
            texture,
            preferred: None,
            alpha: 255,
            tint: [255; 3],
        }
    }
}

/// The hotbar cells' background art, by cell index.
const SLOT_ART: [&str; 9] = [
    "textures/ui/hotbar_0",
    "textures/ui/hotbar_1",
    "textures/ui/hotbar_2",
    "textures/ui/hotbar_3",
    "textures/ui/hotbar_4",
    "textures/ui/hotbar_5",
    "textures/ui/hotbar_6",
    "textures/ui/hotbar_7",
    "textures/ui/hotbar_8",
];

/// A sprite from the HUD carrier's own page (art the pack's `textures/ui` lacks).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SheetSprite {
    pub page: u16,
    pub uv: [u16; 4],
}

/// What the native renderers draw this frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudPaint {
    /// Relative to the heart control's top-left; rows grow upward.
    pub hearts: HeartPaint,
    /// Relative to the armor control's top-left, above the heart rows.
    pub armor: Vec<Cell>,
    /// Relative to the hunger control's position, which is the row's right end.
    pub hunger: HungerPaint,
    pub bubbles: Vec<Cell>,
    pub mount_hearts: Vec<Cell>,
    /// The vanilla column `mob_effects_renderer` draws.
    pub effects: MobEffects,
    /// The Java rows `java_mob_effects_renderer` draws, relative to its control's top-right corner.
    pub java_effects: Vec<Cell>,
    /// Jump-bar background and fill over the XP bar, with the filled fraction of the bar's
    /// width in `0.0..=1.0`, so a bar widened for the touch hotbar still fills completely.
    pub mount_jump: Option<(SheetSprite, SheetSprite, f32)>,
    /// Client-managed stamina as `(filled, ceiling)` fractions of the full range,
    /// already capped by hunger; the built-in pack draws it as a custom bar.
    pub stamina: Option<(f32, f32)>,
    pub locator: Option<LocatorPaint>,
    pub hotbar_cooldowns: [f32; 9],
    pub crosshair: Option<SheetSprite>,
    pub crosshair_blend: ui::UiBlendMode,
    /// The smoothed light behind the vignette; `None` draws no vignette at all.
    pub vignette: Option<f32>,
}

impl HudPaint {
    /// Every texture path the renderers may draw this frame, pack overrides included.
    pub fn textures(&self) -> impl Iterator<Item = &str> {
        [
            &self.armor,
            &self.bubbles,
            &self.mount_hearts,
            &self.java_effects,
        ]
        .into_iter()
        .flatten()
        .flat_map(|cell| cell.preferred.into_iter().chain([cell.texture]))
        .chain(self.effects.textures())
        .chain(self.hearts.textures())
        .chain(self.hunger.textures())
        .chain(self.locator.iter().flat_map(LocatorPaint::textures))
        .chain(SLOT_ART)
        .chain(self.mount_jump.iter().flat_map(|_| MOUNT_JUMP_TEXTURES))
        .chain(self.crosshair.into_iter().flat_map(|_| {
            [
                CROSSHAIR_TEXTURE,
                assets::HudTextureRole::Crosshair.source_path(),
            ]
        }))
    }

    /// Whether the native renderers paint `other` exactly as they paint `self`.
    pub fn paints_as(&self, other: &Self) -> bool {
        let Self {
            hearts,
            armor,
            hunger,
            bubbles,
            mount_hearts,
            effects,
            java_effects,
            mount_jump,
            stamina,
            locator,
            hotbar_cooldowns,
            crosshair,
            crosshair_blend,
            vignette,
        } = self;
        hearts.paints_as(&other.hearts)
            && *armor == other.armor
            && *hunger == other.hunger
            && *bubbles == other.bubbles
            && *mount_hearts == other.mount_hearts
            && *effects == other.effects
            && *java_effects == other.java_effects
            && *mount_jump == other.mount_jump
            && *stamina == other.stamina
            && *locator == other.locator
            && *hotbar_cooldowns == other.hotbar_cooldowns
            && *crosshair == other.crosshair
            && *crosshair_blend == other.crosshair_blend
            && vignette.map(vignette::drawn_alpha) == other.vignette.map(vignette::drawn_alpha)
    }
}

/// The side of a hotbar cell's cooldown overlay, in GUI px.
const COOLDOWN_SIDE: f32 = 16.0;

/// The least cooldown progress that draws as `progress` does: the overlay covers whole GUI px
/// rows, so progress between two rows changes nothing.
pub fn drawn_cooldown(progress: f32) -> f32 {
    (COOLDOWN_SIDE * progress.clamp(0.0, 1.0)).ceil() / COOLDOWN_SIDE
}

/// Advance an admitted hunger control and return its render-update count.
pub type HungerUpdate<'a> = &'a dyn Fn(&str, Option<u64>) -> u64;

/// The HUD's native renderers over this frame's captured state.
pub struct HudRenderer<'a> {
    pub hud: &'a HudPaint,
    /// Per-control updates advance only when a hunger renderer reaches painting.
    pub hunger_update: Option<HungerUpdate<'a>>,
    /// Optional union of the bottom HUD's actually painted logical bounds.
    pub bounds: Option<&'a ui_engine::engine::PaintBounds>,
    /// Optional union of the effect icons' actually painted logical bounds.
    pub effect_bounds: Option<&'a ui_engine::engine::PaintBounds>,
    /// Optional list of the cursor controls that reached painting, with or without art.
    pub cursors: Option<&'a RefCell<Vec<PaintedCursor>>>,
}

/// One cursor control that reached painting.
#[derive(Clone, Debug)]
pub struct PaintedCursor {
    /// Its control's size, in GUI pixels.
    pub size: [f32; 2],
    /// The ids of the nodes that drew it.
    pub nodes: Range<u32>,
}

impl CustomRenderer for HudRenderer<'_> {
    fn paint(
        &mut self,
        node: &CustomDraw<'_>,
        canvas: &mut Canvas<'_>,
    ) -> Result<bool, PaintError> {
        let observes_effects = self.effect_bounds.is_some()
            && matches!(
                node.renderer,
                MOB_EFFECTS_RENDERER | JAVA_MOB_EFFECTS_RENDERER
            );
        let first = canvas.next_id();
        let (kind, painted) = if self.bounds.is_some() || observes_effects {
            canvas.capture_paint_bounds(|canvas| paint(canvas, self.hud, self.hunger_update, node))
        } else {
            (paint(canvas, self.hud, self.hunger_update, node), None)
        };
        if kind == PaintKind::Bottom
            && let (Some(bounds), Some(painted)) = (self.bounds, painted)
        {
            bounds.include(painted);
        }
        if kind == PaintKind::Effects
            && let (Some(bounds), Some(painted)) = (self.effect_bounds, painted)
        {
            bounds.include(painted);
        }
        if node.renderer == CURSOR_RENDERER
            && !node.suppressed
            && let Some(cursors) = self.cursors
        {
            let [left, top, right, bottom] = node.dest;
            cursors.borrow_mut().push(PaintedCursor {
                size: [right - left, bottom - top].map(|side| side / canvas.px()),
                nodes: first..canvas.next_id(),
            });
        }
        Ok(kind != PaintKind::Unknown)
    }

    fn textures<'s>(&'s self, _drawn: &dyn Fn(&str) -> bool, texture: &mut dyn FnMut(&'s str)) {
        for path in self.hud.textures() {
            texture(path);
        }
    }
}

/// Where an admitted native renderer's artwork belongs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PaintKind {
    Bottom,
    Effects,
    Other,
    Unknown,
}

/// Paints native artwork and identifies whether it belongs to the bottom HUD.
fn paint(
    canvas: &mut Canvas<'_>,
    hud: &HudPaint,
    hunger_update: Option<HungerUpdate<'_>>,
    node: &CustomDraw<'_>,
) -> PaintKind {
    let (key, data, dest) = (node.key, node.data, node.dest);
    let alpha = &|color: [u8; 4]| node.alpha(color);
    let top_left = [dest[0], dest[1]];
    // The built-in Java pack opts its status controls into vertical columns; packs
    // that place these renderers without the property keep the horizontal rows.
    let vertical = data.get("orientation").and_then(Value::as_str) == Some("vertical");
    let cells = match node.renderer {
        "heart_renderer" => {
            let visible = visible_bounds(canvas);
            if visible[0] < visible[2] && visible[1] < visible[3] {
                let cells: Vec<Cell> = if vertical {
                    hud.hearts
                        .visible_cells_vertical(top_left, canvas.px(), visible)
                        .collect()
                } else {
                    hud.hearts
                        .visible_cells(top_left, canvas.px(), visible)
                        .collect()
                };
                for cell in &cells {
                    paint_cell(canvas, cell, top_left, visible, alpha);
                }
            }
            return PaintKind::Bottom;
        }
        "armor_renderer" => {
            if vertical {
                paint_cells(canvas, alpha, top_left, &vertical_cells(&hud.armor, 0));
                return PaintKind::Bottom;
            }
            (&hud.armor, top_left, PaintKind::Bottom)
        }
        HUNGER_RENDERER => {
            let updates = hunger_update.map_or(1, |advance| {
                advance(
                    key,
                    data.get(json_ui::CUSTOM_CONTROL_INSTANCE_KEY)
                        .and_then(Value::as_u64),
                )
            });
            let visible = visible_bounds(canvas);
            let cells: Vec<Cell> = if vertical {
                hud.hunger.cells_vertical(updates).collect()
            } else {
                hud.hunger.cells(updates).collect()
            };
            for cell in &cells {
                paint_cell(canvas, cell, top_left, visible, alpha);
            }
            return PaintKind::Bottom;
        }
        "bubbles_renderer" => {
            if vertical {
                paint_cells(canvas, alpha, top_left, &vertical_cells(&hud.bubbles, 0));
                return PaintKind::Bottom;
            }
            (&hud.bubbles, top_left, PaintKind::Bottom)
        }
        "horse_heart_renderer" => {
            if vertical {
                // Mount hearts continue the health column above the player's hearts.
                paint_cells(
                    canvas,
                    alpha,
                    top_left,
                    &vertical_cells(&hud.mount_hearts, hud.hearts.total),
                );
                return PaintKind::Bottom;
            }
            (&hud.mount_hearts, top_left, PaintKind::Bottom)
        }
        JAVA_MOB_EFFECTS_RENDERER => (&hud.java_effects, [dest[2], dest[1]], PaintKind::Effects),
        MOB_EFFECTS_RENDERER => {
            mob_effects::paint(canvas, &hud.effects, dest, alpha);
            return PaintKind::Effects;
        }
        "hotbar_slots_renderer" => {
            let [width, height] = assets::HudTextureRole::Hotbar0
                .expected_size()
                .map(|side| side as f32 * canvas.px());
            for (index, texture) in SLOT_ART.iter().enumerate() {
                let left = dest[0] + index as f32 * width;
                slot_texture(
                    canvas,
                    texture,
                    [left, dest[1], left + width, dest[1] + height],
                    alpha,
                );
            }
            return PaintKind::Bottom;
        }
        "hotbar_renderer" => {
            slot_art(canvas, data, dest, alpha);
            return PaintKind::Bottom;
        }
        STAMINA_RENDERER => {
            if let Some((filled, ceiling)) = hud.stamina {
                let _ = canvas.solid(dest, alpha(STAMINA_TRACK));
                let fraction = filled.min(ceiling).clamp(0.0, 1.0);
                let height = (dest[3] - dest[1]) * fraction;
                if height > 0.0 {
                    let _ = canvas.solid(
                        [dest[0], dest[3] - height, dest[2], dest[3]],
                        alpha(STAMINA_PROGRESS),
                    );
                }
            }
            return PaintKind::Bottom;
        }
        "horse_jump_renderer" => {
            if let Some((background, fill, filled)) = hud.mount_jump {
                let [empty, full] = MOUNT_JUMP_TEXTURES;
                let background = standalone_sprite(canvas, empty).unwrap_or(background);
                let fill = standalone_sprite(canvas, full).unwrap_or(fill);
                sheet(canvas, background, dest, alpha);
                let fraction = filled.clamp(0.0, 1.0);
                let width = (dest[2] - dest[0]) * fraction;
                if width > 0.0 {
                    let mut uv = fill.uv;
                    let span = f32::from(uv[2] - uv[0]);
                    uv[2] = uv[0] + (span * fraction).round() as u16;
                    let clipped = SheetSprite { uv, ..fill };
                    sheet(
                        canvas,
                        clipped,
                        [dest[0], dest[1], dest[0] + width, dest[3]],
                        alpha,
                    );
                }
            }
            return PaintKind::Bottom;
        }
        // The built-in Java pack's notched boss-bar overlay.
        "java_boss_notches" => {
            let notches = data
                .get("#bar_notches")
                .and_then(Value::as_f64)
                .map_or(0, |notches| notches.clamp(0.0, 64.0) as u32);
            let width = dest[2] - dest[0];
            let px = canvas.px();
            for notch in 1..notches {
                let x = dest[0] + width * notch as f32 / notches as f32;
                let _ = canvas.solid([x, dest[1], x + px, dest[3]], alpha([0, 0, 0, 255]));
            }
            return PaintKind::Other;
        }
        CURSOR_RENDERER => {
            if let Some(sprite) = hud.crosshair {
                crosshair(canvas, sprite, dest, hud.crosshair_blend);
            }
            return PaintKind::Other;
        }
        "hotbar_cooldown_renderer" => {
            let index = data
                .get("#collection_index")
                .and_then(Value::as_f64)
                .filter(|index| (0.0..9.0).contains(index) && index.fract() == 0.0)
                .map(|index| index as usize);
            if let Some(progress) = index.and_then(|index| hud.hotbar_cooldowns.get(index))
                && progress.is_finite()
                && *progress > 0.0
            {
                let px = canvas.px();
                let side = COOLDOWN_SIDE;
                let left = (dest[0] + dest[2] - side * px) * 0.5;
                let top = (dest[1] + dest[3] - side * px) * 0.5;
                let progress = drawn_cooldown(*progress);
                let start = (side * (1.0 - progress)).floor();
                let height = (side * progress).ceil();
                let _ = canvas.solid(
                    [
                        left,
                        top + start * px,
                        left + side * px,
                        top + (start + height) * px,
                    ],
                    alpha([255, 255, 255, 127]),
                );
            }
            return PaintKind::Bottom;
        }
        LOCATOR_RENDERER => {
            if let Some(locator) = &hud.locator {
                locator::paint(canvas, locator, dest, alpha);
            }
            return PaintKind::Bottom;
        }
        "vignette_renderer" => {
            if let Some(light) = hud.vignette {
                vignette::paint(canvas, light, data);
            }
            return PaintKind::Other;
        }
        // Renderers with no Cinnabar state draw nothing, as with no data.
        "dash_renderer"
        | "progress_indicator_renderer"
        | "camera_renderer"
        | "editor_gizmo_renderer"
        | "editor_compass_renderer"
        | "editor_volume_highlight_renderer" => return PaintKind::Other,
        _ => return PaintKind::Unknown,
    };
    let (cells, origin, kind) = cells;
    let visible = visible_bounds(canvas);
    if visible[0] < visible[2] && visible[1] < visible[3] {
        for cell in cells {
            paint_cell(canvas, cell, origin, visible, alpha);
        }
    }
    kind
}

/// Intersects the inherited clip with the physical viewport.
fn visible_bounds(canvas: &Canvas<'_>) -> [f32; 4] {
    let screen = canvas.screen();
    let clip = canvas.clip().unwrap_or(screen);
    [
        clip[0].max(screen[0]),
        clip[1].max(screen[1]),
        clip[2].min(screen[2]),
        clip[3].min(screen[3]),
    ]
}

/// Paints captured horizontal-row cells when the control asks for a vertical column.
fn paint_cells(
    canvas: &mut Canvas<'_>,
    alpha: &dyn Fn([u8; 4]) -> [u8; 4],
    origin: [f32; 2],
    cells: &[Cell],
) {
    let visible = visible_bounds(canvas);
    if visible[0] < visible[2] && visible[1] < visible[3] {
        for cell in cells {
            paint_cell(canvas, cell, origin, visible, alpha);
        }
    }
}

/// Restacks a captured row as one vertical column: cells sharing a horizontal
/// position keep that position's sequence slot, stacked bottom-to-top above `base`.
fn vertical_cells(cells: &[Cell], base: u32) -> Vec<Cell> {
    let mut slots: Vec<[f32; 2]> = Vec::new();
    cells
        .iter()
        .map(|cell| {
            let slot = match slots.iter().position(|at| *at == cell.at) {
                Some(slot) => slot as u32,
                None => {
                    slots.push(cell.at);
                    (slots.len() - 1) as u32
                }
            };
            let mut cell = cell.clone();
            cell.at = [
                0.0,
                -COLUMN_FIRST_RISE - (base + slot) as f32 * COLUMN_PITCH,
            ];
            cell
        })
        .collect()
}

/// Emits one cell only when its animated bounds intersect the visible region.
fn paint_cell(
    canvas: &mut Canvas<'_>,
    cell: &Cell,
    origin: [f32; 2],
    visible: [f32; 4],
    alpha: &dyn Fn([u8; 4]) -> [u8; 4],
) {
    let px = canvas.px();
    let x = origin[0] + cell.at[0] * px;
    let y = origin[1] + cell.at[1] * px;
    let bounds = [x, y, x + cell.size[0] * px, y + cell.size[1] * px];
    paint_sprite(
        canvas,
        cell.preferred,
        cell.texture,
        bounds,
        [cell.tint[0], cell.tint[1], cell.tint[2], cell.alpha],
        visible,
        alpha,
    );
}

/// Draws `texture` (or `preferred`, when the pack holds it) at logical `bounds` with the
/// straight `color`, when they intersect the visible region.
fn paint_sprite(
    canvas: &mut Canvas<'_>,
    preferred: Option<&str>,
    texture: &str,
    bounds: [f32; 4],
    color: [u8; 4],
    visible: [f32; 4],
    alpha: &dyn Fn([u8; 4]) -> [u8; 4],
) {
    if bounds[2] <= visible[0]
        || bounds[3] <= visible[1]
        || bounds[0] >= visible[2]
        || bounds[1] >= visible[3]
    {
        return;
    }
    let color = alpha(color);
    // Canvas draws missing paths as white, which would hide the regular sprite.
    let visual = preferred
        .filter(|path| !canvas.textures().missing(path))
        .and_then(|path| canvas.sprite(path, json_ui::UvRect::full(), color, Default::default()))
        .or_else(|| canvas.sprite(texture, json_ui::UvRect::full(), color, Default::default()));
    if let Some(visual) = visual {
        let _ = canvas.push(visual, bounds);
    }
}

/// The hotbar slot background for the cell the control's collection index names.
fn slot_art(
    canvas: &mut Canvas<'_>,
    data: &BTreeMap<String, Value>,
    dest: [f32; 4],
    alpha: &dyn Fn([u8; 4]) -> [u8; 4],
) {
    let index = data
        .get("#collection_index")
        .and_then(Value::as_f64)
        .map_or(0, |index| index.clamp(0.0, 8.0) as usize);
    slot_texture(canvas, SLOT_ART[index], dest, alpha);
}

/// Paints one slot background with the control's inherited alpha and clip.
fn slot_texture(
    canvas: &mut Canvas<'_>,
    texture: &str,
    dest: [f32; 4],
    alpha: &dyn Fn([u8; 4]) -> [u8; 4],
) {
    if let Some(visual) = canvas.sprite(
        texture,
        json_ui::UvRect::full(),
        alpha([255; 4]),
        Default::default(),
    ) {
        let _ = canvas.push(visual, dest);
    }
}

fn sheet(
    canvas: &mut Canvas<'_>,
    sprite: SheetSprite,
    bounds: [f32; 4],
    alpha: &dyn Fn([u8; 4]) -> [u8; 4],
) {
    let visual = UiVisual::Sprite {
        texture_page: sprite.page,
        uv: sprite.uv,
        color: alpha([255; 4]),
    };
    let _ = canvas.push(visual, bounds);
}

/// Resolves standalone pack artwork in atlas texels before clipping or blending.
fn standalone_sprite(canvas: &Canvas<'_>, path: &str) -> Option<SheetSprite> {
    let (page, [x, y, width, height]) = canvas.textures().sprite(path)?;
    Some(SheetSprite {
        page,
        uv: [x, y, x + width, y + height].map(|value| value as u16),
    })
}

/// Centers the pack crosshair or built-in art with the selected color blending.
fn crosshair(canvas: &mut Canvas<'_>, sprite: SheetSprite, dest: [f32; 4], blend: ui::UiBlendMode) {
    let role = assets::HudTextureRole::Crosshair;
    let standalone =
        standalone_sprite(canvas, CROSSHAIR_TEXTURE).map(|sprite| (sprite, CROSSHAIR_SIDE));
    let from_icons = standalone.is_none();
    let (sprite, gui_side) = standalone
        .or_else(|| {
            let (page, [x, y, width, height]) = canvas.textures().sprite(role.source_path())?;
            let [crop_x, crop_y, crop_width, crop_height] = role.source_crop()?;
            let [native_width, native_height] = assets::HUD_ICONS_SHEET_SIZE;
            let scale_x = width / native_width as f32;
            let scale_y = height / native_height as f32;
            Some((
                SheetSprite {
                    page,
                    uv: [
                        x + crop_x as f32 * scale_x,
                        y + crop_y as f32 * scale_y,
                        x + (crop_x + crop_width) as f32 * scale_x,
                        y + (crop_y + crop_height) as f32 * scale_y,
                    ]
                    .map(|value| value.round() as u16),
                },
                role.expected_size()[0] as f32,
            ))
        })
        .unwrap_or((sprite, role.expected_size()[0] as f32));
    let side = gui_side * canvas.px();
    let x = (dest[0] + dest[2] - side) * 0.5;
    let y = (dest[1] + dest[3] - side) * 0.5;
    let visual = match blend {
        ui::UiBlendMode::Invert => UiVisual::InvertedSprite {
            texture_page: sprite.page,
            uv: sprite.uv,
        },
        ui::UiBlendMode::Alpha | ui::UiBlendMode::Backdrop | ui::UiBlendMode::Filter => {
            if from_icons {
                UiVisual::RgbCoverageSprite {
                    texture_page: sprite.page,
                    uv: sprite.uv,
                    color: [255; 4],
                }
            } else {
                UiVisual::Sprite {
                    texture_page: sprite.page,
                    uv: sprite.uv,
                    color: [255; 4],
                }
            }
        }
    };
    let bounds = canvas.snap_sprite_bounds([x, y, x + side, y + side]);
    let _ = canvas.push(visual, bounds);
}

#[cfg(test)]
mod tests {
    use super::drawn_cooldown;

    /// A cooldown running down must publish one value for each row it uncovers, not each tick.
    #[test]
    fn cooldowns_change_only_with_the_rows_they_cover() {
        let ticks = 400_u16;
        let mut drawn: Vec<f32> = (0..=ticks)
            .map(|tick| drawn_cooldown(f32::from(tick) / f32::from(ticks)))
            .collect();
        for (tick, drawn) in drawn.iter().enumerate() {
            let rows = (tick as f32 / f32::from(ticks) * 16.0).ceil();
            assert_eq!(drawn * 16.0, rows, "tick {tick}");
        }
        drawn.dedup();
        assert_eq!(drawn.len(), 17);
    }
}
