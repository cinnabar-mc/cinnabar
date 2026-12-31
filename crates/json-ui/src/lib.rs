//! Parser, resolver, and layout engine for Bedrock JSON-UI.
//!
//! The pipeline reads the on-disk `ui/*.json` (tolerant JSON5), applies `@base`
//! inheritance, substitutes `$var`/global references, evaluates `ignored` and
//! `variables[]` conditionals, and records factory mappings into a concrete
//! [`ResolvedControl`] tree. From there [`layout`] evaluates the size/offset
//! expressions ([`expr`]) against a virtual root size and positions every control,
//! and [`emit`] flattens the placed tree into layer-ordered draw commands,
//! nine-slicing sprites from their texture sidecars ([`sidecar`]). [`bind`] resolves
//! `#bindings` against a screen data source and expands factory collections and
//! grids, [`widgets`] drives the engine-owned control states from a caller-held
//! [`ViewState`], [`input`] reports interactive regions and mappings, [`pack`]
//! overlays server resource-pack ui over the vanilla catalog, and [`form`]
//! renders a decoded server form through its vanilla template.

mod anim;
mod bind;
mod bound_tree;
mod catalog;
mod component;
mod context;
mod emit;
mod env;
mod expr;
pub mod filter;
mod form;
mod hud;
mod input;
mod json5;
mod label;
mod layout;
mod layout_cache_key;
mod localize;
mod lru;
mod merge;
mod pack;
pub mod position;
mod predicate;
mod resolve;
pub mod rounded;
mod scene;
mod screens;
pub mod scrollbar;
mod sidecar;
mod sprite;
mod state;
mod template_equivalence;
pub mod transform;
mod tree;
pub mod vanilla;
pub mod vector_path;
mod widgets;

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

pub use anim::{
    AnimEvent, AnimGraph, AnimKind, AnimNode, Animated, AnimationRecord, Animator, ControlAnims,
    Easing, FlipWrite, GeometryLayout, HudCadence, Motion, NodeAnim, Written,
};
pub use bind::{
    BindState, CUSTOM_CONTROL_INSTANCE_KEY, CollectionItem, ControlLibrary, DataSource,
    EmptyLibrary, FactoryItem, bind, bind_incremental, bind_reporting, bind_shared, bind_stateful,
    derives_from, rebind, scoped_key,
};
pub use bound_tree::{BoundTree, LaidTree};
pub use catalog::{Catalog, ControlScope, LoadError, ROOT_NAMESPACE, RawControl};
pub use component::{
    ButtonEvent, ButtonInput, CARET_BLINK_SECONDS, CARET_GLYPH, Components, CyclerMeta, Dispatch,
    Dispatcher, EditMeta, PointerInput, ScreenEvent, SelectionWheelMeta, SliderMeta, SoundMeta,
    TextEdit, TextType, ToggleManager, ToggleMeta, TooltipMeta, TooltipPopup, Widget,
};
pub use context::Context;
pub use emit::{
    Draw, DrawNode, RectOut, SpriteFilter, SpriteQuad, SpriteRepeat, StateGate, TextAlign, UvRect,
    color_value, emit, emit_gated,
};
pub use env::{Env, FactoryVars};
pub use expr::{AxisContext, Length, Resolved, Term, Unit, length_from_value, parse_length};
pub use form::{
    ActionElement, ActionForm, BoundedCatalogLibrary, ButtonImage, CachedLibrary, CatalogLibrary,
    CustomElement, CustomForm, FormButton, FormModel, FormRender, FormTemplates, ModalForm,
    ResolveCache, bind_form, bind_form_over, form_context, form_data_source, form_factory_id,
    form_template, render_bound, render_bound_cached, render_bound_gated, render_bound_interactive,
    render_form, render_form_with, single_button_modal,
};
pub use hud::{
    BossBar, ChatText, HudBindings, HudChanges, HudGamepad, HudModel, HudSlot, HudText, HudTitle,
    Sidebar, Timed, hud_clocks, hud_context, hud_data_source,
};
pub use input::{
    ControlSound, HitKind, HitRegion, InputComponent, InputMode, InputModeCondition, Mapping,
    MappingScope, MappingType, focus_order, global_mapping, hit_regions, hit_test, press_region,
    region_rect, scroll_target,
};
pub use input::{
    CustomRoute, FOCUS_OVERRIDE_STOP, FocusContainer, FocusDirection, FocusMeta, FocusMove,
    NavigationMode, controller_direction_claimed, default_focus, default_focus_where, navigate,
    next_in_order, set_focus,
};
pub use label::{LabelShape, TextOptions};
pub use layout::{
    LaidOut, LayoutEnv, MeasureCache, Rect, SiblingKeys, TextMeasure, child_key,
    grid_template_columns, layout, layout_with,
};
pub use layout_cache_key::LayoutCacheKey;
pub use localize::{localize_text, localize_text_chars, localize_text_prefix};
pub use pack::{GLOBAL_VARIABLES_PATH, UI_DEFS_PATH};
pub use predicate::{Bindings, Scalar};
pub use resolve::Resolver;
pub use scene::{SceneEntry, SceneStack, ScreenNav, ScreenSettings};
pub use screens::{
    ENGINE_SCREENS, ScreenRender, bind_screen, bind_screen_incremental, is_engine_screen,
    rebind_screen, render_screen, resolve_screen, root_settings, screen_settings,
};
pub use sidecar::{
    AsepriteFrame, AsepriteSheet, NineSlice, TextureMeta, TextureSource, parse_aseprite_sheet,
    parse_texture_meta,
};
pub use sprite::nine_slice;
pub use state::{FocusMemory, LayoutReport, ScrollMetrics, ScrollRetained, ViewState};
pub use template_equivalence::screen_templates_unchanged;
pub use tree::{ControlRef, Factory, Properties, ResolvedControl};
pub use widgets::{Draggable, ScrollMotion};

/// The outcome of a resolution: the tree (absent only when the reference is
/// unknown) and the diagnostics gathered along the way.
#[derive(Debug)]
pub struct Resolution {
    pub control: Option<ResolvedControl>,
    pub diagnostics: Vec<String>,
}

/// Resolve a `namespace.name` reference against `catalog` in `context`.
pub fn resolve(catalog: &Catalog, reference: &str, context: &Context) -> Resolution {
    resolve_in(catalog, reference, &context.root_env(catalog))
}

/// Resolves with a bounded caller-owned tree budget, retaining ordinary catalog semantics.
pub fn resolve_with_limits(
    catalog: &Catalog,
    reference: &str,
    context: &Context,
    depth: usize,
    nodes: usize,
) -> Resolution {
    let mut resolver = Resolver::new(catalog).with_limits(depth, nodes);
    let control = reference.split_once('.').and_then(|(namespace, name)| {
        resolver.resolve(namespace, name, &context.root_env(catalog))
    });
    Resolution {
        control,
        diagnostics: resolver.into_diagnostics(),
    }
}

/// [`resolve`] in a root scope already built from a catalog and context.
fn resolve_in(catalog: &Catalog, reference: &str, root: &env::Env) -> Resolution {
    let mut resolver = Resolver::new(catalog);
    let control = match reference.split_once('.') {
        Some((namespace, name)) => {
            let resolved = resolver.resolve(namespace, name, root);
            if resolved.is_none() {
                resolver.note(format!("unknown control `{reference}`"));
            }
            resolved
        }
        None => {
            resolver.note(format!("reference `{reference}` is not `namespace.name`"));
            None
        }
    };
    Resolution {
        control,
        diagnostics: resolver.into_diagnostics(),
    }
}

/// Returns the property names read by a binding expression, excluding quoted text.
pub fn expression_properties(expression: &str) -> Vec<String> {
    predicate::property_tokens(expression)
}
