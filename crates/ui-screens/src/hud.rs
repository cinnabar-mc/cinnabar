//! The gameplay HUD through the JSON-UI engine: the frame's [`HudModel`] binds to
//! `hud.hud_screen` and the crosshair overlay over the session's pack stack (the built-in Java
//! HUD pack at the bottom). The bound and laid-out screen is reused until the model, catalog,
//! viewport, or scale changes; each frame only repaints it, evaluating fades and the native
//! renderers against the live state.

use json_ui::vanilla::Reference;
use std::{collections::BTreeMap, sync::Arc};

use json_ui::{
    Catalog, Context, DataSource, HitRegion, HudBindings, HudChanges, HudModel, ViewState,
    hud_clocks,
};
use ui::{FONT_DESIGN_PIXEL_TEXELS, IconRef};
use ui_engine::{
    cached_screen::CachedScreen,
    engine::{
        FormEngine, RetainedPaint, ScreenArt,
        item_renderer::ItemRenderer,
        pack_catalog::CarrierRestore,
        screen::{CustomRenderer, PaintError, PaintFrame, ScreenRegistry},
    },
    frame::EngineFrame,
};

use crate::hud_renderers::{HudPaint, HudRenderer, HungerAnimation, PaintedCursor, vignette};

mod chat;
#[cfg(test)]
mod color_tests;
#[cfg(test)]
mod crisp_tests;
mod effects;
mod elements;
pub use elements::ElementMap;
#[cfg(test)]
mod image_tests;
mod pack_cursor;
#[cfg(test)]
mod pack_cursor_tests;
#[cfg(test)]
mod placement_tests;
pub mod prepared;
#[cfg(test)]
mod retention_tests;
mod scoreboard;
#[cfg(test)]
mod scoreboard_tests;
#[cfg(test)]
mod text_background_tests;
mod titles;
mod touch;
#[cfg(test)]
mod touch_tests;
#[cfg(test)]
mod vignette_tests;
#[cfg(test)]
mod visibility_tests;

pub use touch::{HudAction, HudContact, HudTouchPhase, HudTouched, press_target};

/// The built-in Java-styled HUD pack: `(pack path, namespace, bytes)`, layered
/// under every server pack.
pub const JAVA_HUD_PACK: [(&str, &str, &[u8]); 4] = [
    (
        "ui/_global_variables.json",
        "",
        include_bytes!("../../../assets/java-hud/ui/_global_variables.json"),
    ),
    (
        "ui/chat_screen.json",
        "chat",
        include_bytes!("../../../assets/java-hud/ui/chat_screen.json"),
    ),
    (
        "ui/hud_screen.json",
        "hud",
        include_bytes!("../../../assets/java-hud/ui/hud_screen.json"),
    ),
    (
        "ui/scoreboards.json",
        "scoreboard",
        include_bytes!("../../../assets/java-hud/ui/scoreboards.json"),
    ),
];

/// The built-in Java HUD pack's original images, by extensionless pack path.
pub const JAVA_HUD_IMAGES: [(&str, &[u8]); 5] = [
    (
        crate::player_list::CINNABAR_BADGE,
        crate::player_list::CINNABAR_BADGE_PNG,
    ),
    (
        crate::player_list::UNVERIFIED_BADGE,
        crate::player_list::UNVERIFIED_BADGE_PNG,
    ),
    (
        crate::contributor_badge::CONTRIBUTOR_BADGE,
        crate::contributor_badge::CONTRIBUTOR_BADGE_PNG,
    ),
    (
        "textures/ui/hotbar_offhand_left",
        include_bytes!("../../../assets/java-hud/textures/ui/hotbar_offhand_left.png"),
    ),
    (
        "textures/ui/hotbar_offhand_right",
        include_bytes!("../../../assets/java-hud/textures/ui/hotbar_offhand_right.png"),
    ),
];

/// Layers the built-in Java HUD pack and the rules server HUD layers follow over it.
pub fn register(registry: &mut ScreenRegistry) {
    for (path, bytes) in JAVA_HUD_IMAGES {
        registry.builtin_image(path, bytes);
    }
    let catalog = registry.catalog_mut();
    catalog.layer_builtin(install_java_hud);
    catalog.restore_before(CarrierRestore {
        authored: titles::authored,
        restore: titles::restore,
    });
    catalog.restore_before(CarrierRestore {
        authored: effects::authored,
        restore: effects::restore,
    });
    catalog.restore_before(CarrierRestore {
        authored: scoreboard::authored,
        restore: scoreboard::restore,
    });
    catalog.after_layers(scoreboard::follow_score_color);
    catalog.after_layers(chat::prefer_builtin);
}

/// Installs the original HUD artwork below server layers.
fn install_java_hud(catalog: &mut Catalog) {
    catalog.apply_pack(JAVA_HUD_PACK.iter().map(|(path, _, bytes)| (*path, *bytes)));
}

/// The HUD and crosshair screens, carried across frames.
#[derive(Default)]
pub struct HudScreens {
    /// Visibility applied only when the main HUD paints.
    pub hidden: ui::mod_hud::HiddenElements,
    /// Element states retained alongside the paint that drew them. The crosshair's covers
    /// everything its overlay painted, relative to that overlay.
    pub elements: ui::mod_hud::ElementStates,
    element_map: ElementMap,
    pub hud: CachedScreen,
    /// The crosshair overlay screen.
    pub crosshair: CachedScreen,
    /// The toast screen, drawn above everything in game.
    pub toast: CachedScreen,
    /// Where the showing toast takes presses and what they open, when it opens anything.
    pub toast_press: Option<(ui::ToastPress, ui::UiRect)>,
    /// The world-loading screen shown while joining.
    pub loading: CachedScreen,
    /// This frame's fade clocks (title, action bar, item name).
    clocks: BTreeMap<String, f64>,
    opacity: Option<i32>,
    bindings: HudBindings,
    /// Presentation color kept separate from the factory and collection message inputs.
    chat_color: Option<char>,
    chat_mention_color: Option<char>,
    chat_local_player: Arc<str>,
    chat_mentions_only_self: bool,
    crosshair_data: Arc<DataSource>,
    model_clocks: BTreeMap<String, f64>,
    scene_clocks_added: bool,
    hunger_animation: HungerAnimation,
    /// The HUD context, kept while the engine context, placement and chat width stay.
    context: crate::hud_placement::PlacedContext<(crate::hud_placement::HudPlacement, f64)>,
    /// The HUD screen's last paint, reused while nothing it drew from changes.
    hud_paint: RetainedHud,
    /// The crosshair overlay's last paint.
    crosshair_paint: RetainedHud,
    /// What touches did to the HUD screen's controls.
    touch: touch::HudTouch,
}

/// One HUD screen's retained paint and the HUD state it was painted from.
#[derive(Default)]
struct RetainedHud {
    cursor_only: bool,
    hidden: ui::mod_hud::HiddenElements,
    paint: RetainedPaint,
    /// The native renderers' state, item icons, and chat and mention colours the retained paint
    /// drew.
    drawn: Option<(HudPaint, Vec<IconRef>, ChatColors)>,
    /// Hunger controls the paint advanced, advanced again whenever it is reused.
    hunger: Vec<HungerControl>,
    /// Whether the screen's last paint reused the retained one.
    reused: bool,
    /// Actual effect artwork bounds, retained alongside its paint.
    effect_bounds: Option<[f32; 4]>,
    /// The cursors the paint reached, retained alongside it.
    cursors: Vec<PaintedCursor>,
}

/// A hunger control one paint drew.
struct HungerControl {
    key: String,
    instance: Option<u64>,
    /// The update count its row drew at.
    updates: u64,
}

/// The chat message and mention formatting colours a HUD paint's labels read.
type ChatColors = [Option<char>; 2];

impl RetainedHud {
    /// Whether a paint of `paint`, `icons` and `colors` would draw what the retained one did,
    /// with its hunger controls advanced once more from `hunger`.
    fn unchanged(
        &self,
        paint: &HudPaint,
        icons: &[IconRef],
        colors: ChatColors,
        hunger: &HungerAnimation,
    ) -> bool {
        self.drawn
            .as_ref()
            .is_some_and(|(drawn, drawn_icons, drawn_colors)| {
                let same = if self.cursor_only {
                    drawn.crosshair == paint.crosshair
                        && drawn.crosshair_blend == paint.crosshair_blend
                } else {
                    drawn.paints_as(paint)
                };
                same && drawn_icons.as_slice() == icons && *drawn_colors == colors
            })
            && self.hunger_holds(paint, hunger)
    }

    /// Whether every hunger control draws at its next update what it last drew.
    fn hunger_holds(&self, paint: &HudPaint, hunger: &HungerAnimation) -> bool {
        !paint.hunger.saturation_empty
            || self.hunger.iter().all(|control| {
                let next = hunger.next(&control.key, control.instance);
                paint.hunger.draws_alike(control.updates, next)
            })
    }
}

/// What one HUD paint reads.
pub struct HudInput<'a> {
    /// The crosshair overlay rather than the HUD.
    pub crosshair: bool,
    /// Whether the caller's renderers in the paint frame draw exactly as they did when this
    /// screen was last painted, so an otherwise unchanged paint may be reused.
    pub renderers_unchanged: bool,
    pub catalog: &'a Arc<Catalog>,
    /// The HUD context with the chat placement.
    pub context: &'a Context,
    /// What [`HudScreens::begin`] returned.
    pub data: Arc<DataSource>,
    pub paint: &'a HudPaint,
    /// Icons the model's item cells index.
    pub icons: &'a [IconRef],
}

impl HudScreens {
    /// Preserve bindings while relaying out screens for a changed texture pack.
    pub fn invalidate_textures(&mut self) {
        self.hud.invalidate_textures();
        self.crosshair.invalidate_textures();
        self.toast.invalidate_textures();
        self.loading.invalidate_textures();
    }

    /// Drops what the HUD and crosshair latched, as a new session creates both screens again.
    pub fn restart_bindings(&mut self) {
        self.hud.restart_bindings();
        self.crosshair.restart_bindings();
        self.touch = touch::HudTouch::default();
    }

    /// Passes a finger's step to the HUD screen's controls, as last laid out in `hits`.
    pub fn touch(&mut self, hits: &[HitRegion], contact: HudContact) -> HudTouched {
        self.touch.apply(hits, contact)
    }

    /// Lets go of a held HUD press without completing it. Whether the HUD now draws differently.
    pub fn cancel_touch(&mut self) -> bool {
        self.touch.cancel()
    }

    /// The HUD screens' context: `base` with the HUD flags and `placement`'s chat and hotbar.
    /// It is rebuilt only when `base`, placement or the chat width ratio changes.
    pub fn context(
        &mut self,
        base: &Context,
        placement: crate::hud_placement::HudPlacement,
        chat_width_ratio: f64,
    ) -> Context {
        self.context.get(
            base,
            (placement, chat_width_ratio),
            |base, (placement, width)| {
                crate::settings_chat::with_message_width(
                    placement.placed(json_ui::hud_context(&base)),
                    width,
                )
            },
        )
    }

    /// Binds retained semantic components while advancing the live scene and paint clocks.
    pub fn begin(
        &mut self,
        model: Option<(&HudModel, HudChanges, i32)>,
        scene_clock: &BTreeMap<String, f64>,
        session: u64,
        catalog: &Arc<Catalog>,
    ) -> Arc<DataSource> {
        let data = match model {
            None => Arc::clone(&self.crosshair_data),
            Some((model, changes, opacity)) => {
                self.chat_color = model.chat_color;
                self.chat_mention_color = model.chat_mention_color;
                if self.chat_local_player != model.chat_local_player
                    || self.chat_mentions_only_self != model.chat_mentions_only_self
                {
                    self.hud_paint.drawn = None;
                    self.crosshair_paint.drawn = None;
                    self.chat_local_player = Arc::clone(&model.chat_local_player);
                    self.chat_mentions_only_self = model.chat_mentions_only_self;
                }
                if changes.text {
                    self.model_clocks = hud_clocks(model);
                }
                // Scene overrides last until the next main HUD. A fade alone changes no clocks.
                if changes.text || self.scene_clocks_added {
                    self.clocks.clone_from(&self.model_clocks);
                    self.scene_clocks_added = false;
                }
                // Only the last step's handle is kept, so none of them copies the data to write it.
                drop(self.bindings.update(model, changes));
                if changes.status || self.opacity != Some(opacity) {
                    // A status refresh restores the default alpha binding.
                    drop(self.bindings.set_opacity(opacity));
                    self.opacity = Some(opacity);
                }
                self.bindings.set_components(&self.touch.view.components)
            }
        };
        self.scene_clocks_added |= !scene_clock.is_empty();
        self.clocks.extend(
            scene_clock
                .iter()
                .map(|(clock, born)| (clock.clone(), *born)),
        );
        self.hunger_animation.begin(session, catalog);
        data
    }

    /// Paints the HUD screen, or its crosshair overlay, returning its laid-out frame; `frame`'s
    /// renderers draw ahead of the HUD's native and item renderers. A paint whose inputs all
    /// match the screen's last one, with no animation past its `wait` running and no hunger row
    /// about to shake or settle, reuses its output.
    pub fn paint(
        &mut self,
        engine: &FormEngine,
        input: HudInput<'_>,
        frame: &mut PaintFrame<'_>,
    ) -> Result<Option<EngineFrame>, PaintError> {
        let HudInput {
            crosshair,
            renderers_unchanged,
            catalog,
            context,
            data,
            paint,
            icons,
        } = input;
        let reference = if crosshair {
            Reference::HudCrosshairHudCrosshairScreen.as_str()
        } else {
            Reference::HudHudScreen.as_str()
        };
        let px = frame.metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        let language = frame.language;
        let now = frame.now;
        let hunger_animation = std::cell::RefCell::new(&mut self.hunger_animation);
        let advanced = std::cell::RefCell::new(Vec::new());
        let advance_hunger = |key: &str, instance| {
            let updates = hunger_animation.borrow_mut().advance(key, instance);
            advanced.borrow_mut().push(HungerControl {
                key: key.to_owned(),
                instance,
                updates,
            });
            updates
        };
        let color = self.chat_color;
        let mention = self.chat_mention_color;
        let history = Reference::HudChatGridItem
            .as_str()
            .rsplit('.')
            .next()
            .unwrap_or_default();
        let text_format = |node: &json_ui::DrawNode, text: &str| {
            crate::settings_chat::message_text(
                &node.key,
                history,
                text,
                color,
                mention,
                self.chat_mentions_only_self
                    .then_some(self.chat_local_player.as_ref()),
            )
        };
        let clocks = &self.clocks;
        let hidden = self.hidden;
        let bounds: [ui_engine::engine::PaintBounds; ui::mod_hud::VanillaElement::ALL.len()] =
            Default::default();
        let map = std::cell::RefCell::new(&mut self.element_map);
        let reticle = ui::mod_hud::VanillaElement::Crosshair;
        let select = |position, _: &json_ui::DrawNode| {
            if crosshair {
                // The caller hides the overlay whole.
                return Some((reticle.index(), false));
            }
            let element = map.borrow().get(position)?;
            Some((element.index(), hidden.contains(element)))
        };
        let art = ScreenArt {
            select_paint: Some(ui_engine::engine::PaintSelection {
                bounds: &bounds,
                select: &select,
            }),
            text_format: Some(&text_format),
            nearest_sampling: true,
            clocks: Some(clocks),
            ..ScreenArt::default()
        };
        let mut items = ItemRenderer { icons, id_aux: &[] };
        let untouched = ViewState::default();
        let (screen, retained, view) = if crosshair {
            (&mut self.crosshair, &mut self.crosshair_paint, &untouched)
        } else {
            (&mut self.hud, &mut self.hud_paint, &self.touch.view)
        };
        screen.keeps_bindings = true;
        screen.tree_hook = (!crosshair).then_some(pack_cursor::drop_fixed);
        let reuse = (crosshair || retained.hidden == hidden)
            && renderers_unchanged
            && retained.unchanged(paint, icons, [color, mention], &hunger_animation.borrow());
        let paints = retained.paint.paints;
        let caller = std::mem::take(&mut frame.renderers);
        let effect_bounds = ui_engine::engine::PaintBounds::default();
        let cursors = std::cell::RefCell::default();
        let drawn = {
            let mut hud_renderer = HudRenderer {
                hud: paint,
                hunger_update: Some(&advance_hunger),
                bounds: None,
                effect_bounds: Some(&effect_bounds),
                cursors: Some(&cursors),
            };
            let mut renderers: Vec<&mut dyn CustomRenderer> = Vec::with_capacity(caller.len() + 2);
            for renderer in caller.iter_mut() {
                renderers.push(&mut **renderer);
            }
            renderers.push(&mut hud_renderer);
            renderers.push(&mut items);
            let mut paint_frame = frame.with_renderers(&mut renderers);
            engine.draw_retained(
                &mut retained.paint,
                reuse,
                art,
                &mut paint_frame,
                |env, root| {
                    let at = (root, px, language);
                    screen.render_shared_with(reference, catalog, context, data, at, env, view)?;
                    let mut animator = engine.animator();
                    // `art` scales no opacity, so a fade's painted alpha is all it changes.
                    animator.hold_fades();
                    let render = screen.animate(env, &mut animator, now, Some(clocks))?;
                    if !crosshair {
                        map.borrow_mut().refresh(&render.nodes, elements::element);
                    }
                    Some(render)
                },
            )
        };
        frame.renderers = caller;
        let hunger_animation = hunger_animation.into_inner();
        retained.reused = retained.paint.paints == paints && matches!(drawn, Ok(Some(_)));
        if retained.reused {
            // The reused paint's hunger controls advance as painting them would have.
            for control in &retained.hunger {
                hunger_animation.advance(&control.key, control.instance);
            }
        } else {
            // A pack can put other native renderers on its overlay. Keep their dependencies.
            retained.cursor_only = crosshair
                && screen.nodes().iter().all(|node| {
                    !matches!(&node.draw, json_ui::Draw::Custom { renderer, .. }
                    if renderer != crate::hud_renderers::CURSOR_RENDERER)
                });
            retained.hidden = hidden;
            // Each screen keeps the other's states, which its own paint retains.
            for element in ui::mod_hud::VanillaElement::ALL {
                if (element == reticle) == crosshair {
                    let index = element.index();
                    self.elements[index] =
                        ui::mod_hud::ElementState::from_paint(bounds[index].get(), px);
                }
            }
            retained.effect_bounds = effect_bounds.get();
            retained.cursors = cursors.into_inner();
            // A fade can repaint with unchanged native rows and icons. An overlay changing
            // from cursor-only to other controls needs the full set of inputs again.
            if !matches!(drawn, Ok(Some(_))) {
                retained.drawn = None;
            } else if !reuse || crosshair {
                retained.drawn = Some((paint.clone(), icons.to_vec(), [color, mention]));
            }
            retained.hunger = advanced.into_inner();
        }
        drawn
    }

    /// The clock value, in seconds, until which the HUD screen's, or the crosshair overlay's, last
    /// paint would be reused while everything it was painted from holds; infinite once settled.
    /// None when it was not kept or an animation it drew still changes it. A fade that may still
    /// paint alike bounds nothing: [`Self::repeat_settled_animations`] finds the frame it changes
    /// on. The renderers that step once a paint are apart from the clock too: see
    /// [`Self::native_paint_holds`].
    pub fn holds_until(&self, engine: &FormEngine, crosshair: bool) -> Option<f64> {
        let retained = self.retained(crosshair);
        retained.drawn.as_ref()?;
        engine.retained_holds_until(&retained.paint)
    }

    /// Whether painting the HUD screen, or the crosshair overlay, once more would step its hunger
    /// rows and the vignette, whose light would become `light`, without drawing them differently.
    pub fn native_paint_holds(&self, crosshair: bool, light: Option<f32>) -> bool {
        let retained = self.retained(crosshair);
        retained.drawn.as_ref().is_some_and(|(paint, _, _)| {
            let alpha = |light: Option<f32>| light.map(vignette::drawn_alpha);
            alpha(paint.vignette) == alpha(light)
                && retained.hunger_holds(paint, &self.hunger_animation)
        })
    }

    fn retained(&self, crosshair: bool) -> &RetainedHud {
        if crosshair {
            &self.crosshair_paint
        } else {
            &self.hud_paint
        }
    }

    /// Ticks a held paint's animations at `now` for a frame that is not built, as reusing it
    /// would; `false` when the HUD screen's, or the crosshair overlay's, paint would now draw
    /// differently. Ticking again at the same `now` changes nothing.
    pub fn repeat_settled_animations(
        &self,
        engine: &FormEngine,
        crosshair: bool,
        now: f64,
    ) -> bool {
        engine.repeat_retained(&self.retained(crosshair).paint, now)
    }

    /// The main HUD paint owns the node indices recorded by its held fades.
    pub fn patch_hud_fades(
        &mut self,
        engine: &FormEngine,
        now: f64,
        patch: impl FnMut(usize, &mut ui::UiNode, u8, u8) -> bool,
    ) -> bool {
        self.hud_paint.paint.patch_fades(engine, now, patch)
    }

    /// Advances the hunger controls a reused paint of the HUD screen, or the crosshair overlay,
    /// would, for a frame that is not built.
    pub fn repeat_settled_hunger(&mut self, crosshair: bool) {
        let retained = if crosshair {
            &self.crosshair_paint
        } else {
            &self.hud_paint
        };
        for control in &retained.hunger {
            self.hunger_animation
                .advance(&control.key, control.instance);
        }
    }

    /// The last HUD paint's visible effect artwork, in logical pixels relative to safe content.
    pub fn effect_bounds(&self) -> Option<[f32; 4]> {
        self.hud_paint.effect_bounds
    }

    /// Blanks, in the crosshair overlay's painted `nodes`, each cursor the HUD's last paint put a
    /// pack cursor over, and returns whether that left none. `screen` is the window's size in
    /// logical pixels, and `px` a GUI pixel's.
    pub fn hide_cancelled_cursors(
        &self,
        screen: [f32; 2],
        px: f32,
        nodes: &mut [ui::UiNode],
    ) -> bool {
        pack_cursor::blank_cancelled(
            &self.hud_paint.cursors,
            &self.crosshair_paint.cursors,
            screen,
            px,
            nodes,
        )
    }

    /// Whether the HUD screen's, or the crosshair overlay's, last paint reused its previous
    /// output instead of running its renderers.
    pub fn reused(&self, crosshair: bool) -> bool {
        self.retained(crosshair).reused
    }

    /// Paints each HUD screen ran rather than reused: `[hud, crosshair]`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn paints(&self) -> [usize; 2] {
        [
            self.hud_paint.paint.paints,
            self.crosshair_paint.paint.paints,
        ]
    }

    /// Drops both screens' retained paints, so their next paints run in full.
    #[cfg(any(test, feature = "test-support"))]
    pub fn forget_paints(&mut self) {
        self.hud_paint = RetainedHud::default();
        self.crosshair_paint = RetainedHud::default();
    }

    /// Apply the same element selection as the HUD painter to an original layout index.
    /// A mod can change the hidden set without invalidating that layout.
    pub fn shown_hud_draw(
        &self,
        index: usize,
        hidden: ui::mod_hud::HiddenElements,
    ) -> Option<&json_ui::DrawNode> {
        if self
            .element_map
            .get(index)
            .is_some_and(|element| hidden.contains(element))
        {
            return None;
        }
        self.hud.shown_draw(index)
    }

    /// The fade clocks of the last painted frame.
    pub fn clocks(&self) -> &BTreeMap<String, f64> {
        &self.clocks
    }
}
