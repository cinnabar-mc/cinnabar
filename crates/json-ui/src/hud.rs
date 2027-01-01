//! The gameplay HUD's controller data: a [`HudModel`] of what the player sees,
//! mapped onto the `#bindings`, collections, and factory-created controls the
//! vanilla `hud_screen.json`, `scoreboards.json`, and `hud_crosshair_overlay.json`
//! read, as the client's HUD and scoreboard screen controllers feed them.
//! Binding and property-bag names match those files and the vanilla HUD controller.

use serde_json::Value;
use std::sync::Arc;

use crate::Context;
use crate::bind::{CollectionItem, DataSource, FactoryItem};
use crate::predicate::Scalar;

/// Everything the HUD templates bind, as plain values. Times are seconds on the
/// caller's animation clock.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudModel {
    pub survival_ui: bool,
    pub armor_visible: bool,
    pub hide_centered: bool,
    pub hotbar_visible: bool,
    /// Shows inventory access beside the classic hotbar on touch-capable hosts.
    pub touch_inventory: bool,
    /// The controller's button icons while gamepad input is active.
    pub gamepad: Option<HudGamepad>,
    /// The classic experience bar shows (else the hotbar stands alone).
    pub xp_bar: bool,
    /// Server locations replace the experience artwork while retaining its level label.
    pub locator_bar: bool,
    pub exp_progress: f64,
    pub level: u32,
    /// The built-in pack's stamina bar shows (only survival publishes stamina).
    pub stamina_visible: bool,
    /// Stamina filled fraction of its full range, before the hunger ceiling.
    pub stamina_progress: f64,
    /// Hunger fraction ceiling for the stamina bar, `0.0..=1.0`.
    pub stamina_cap: f64,
    pub hotbar: Vec<HudSlot>,
    /// Not a vanilla binding: the built-in Java pack's offhand slot reads it as
    /// the `offhand_items` collection and `#offhand_visible`.
    pub offhand: Option<HudSlot>,
    pub riding_hearts: bool,
    pub bubbles_visible: bool,
    pub paper_doll: bool,
    pub effects_visible: bool,
    pub spectator: bool,
    pub title: Option<HudTitle>,
    /// Controller inputs retained after native title instances finish their animations.
    /// None derives the input from `title` for callers supplying only a timed title model.
    pub title_text: Option<String>,
    pub subtitle_text: Option<String>,
    pub actionbar: Option<Timed>,
    /// Controller request identity; absent uses the action bar's creation clock.
    pub actionbar_creation_id: Option<u64>,
    /// The tip text above the hotbar, which server packs reposition (the
    /// Lumine array list moves it to the screen's top right).
    pub tip: Option<Timed>,
    pub item_name: Option<Timed>,
    /// Ordinary popup, which takes the item-text field from `item_name` while it is present.
    pub popup: Option<Timed>,
    /// Jukebox notification, emitted by `item_text_factory` independently of the action bar.
    pub jukebox_popup: Option<Timed>,
    pub chat: Vec<Timed>,
    /// Optional presentation color; parser inputs retain the original message bytes.
    pub chat_color: Option<char>,
    /// Optional mention color applied only to decoded message labels.
    pub chat_mention_color: Option<char>,
    /// The current local actor display name used for mention matching.
    pub chat_local_player: std::sync::Arc<str>,
    /// Restricts mention coloring to the local display name and all-player mentions.
    pub chat_mentions_only_self: bool,
    pub chat_visible: bool,
    /// Seconds a chat line stays before its fade.
    pub chat_lifetime: f64,
    pub chat_background_opacity: f64,
    pub chat_text: ChatText,
    pub sidebar: Option<Sidebar>,
    pub boss_bars: Vec<BossBar>,
    /// The `Position: x, y, z` line, when the world shows coordinates.
    pub player_position: Option<String>,
    /// The `Days played: n` line, when the world shows days played.
    pub days_played: Option<String>,
    /// The text-background opacity setting, behind titles, action bar messages, the position and
    /// days lines and the sidebar.
    pub text_background_alpha: f64,
}

/// Chat label sizing the chat settings choose, shared by closed and open chat.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChatText {
    /// The `$chat_font_scale_factor` multiplier on the chat font.
    pub font_scale: f64,
    /// The `$chat_line_spacing` padding between wrapped chat lines.
    pub line_spacing: f64,
}

impl Default for ChatText {
    /// The pack's unscaled, unpadded chat text.
    fn default() -> Self {
        Self {
            font_scale: 1.0,
            line_spacing: 0.0,
        }
    }
}

/// Texture names relative to `textures/ui`. Unbound actions have no prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HudGamepad {
    pub emote: Option<&'static str>,
    pub drop_item: Option<&'static str>,
    pub inventory: Option<&'static str>,
}

/// One hotbar cell: an index into the caller's icon table, the count, and the
/// durability fraction of a damageable item.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudSlot {
    pub icon: Option<usize>,
    /// The stack's vanilla `#item_id_aux` key; `None` for an empty cell.
    pub id_aux: Option<i32>,
    pub count: u32,
    pub selected: bool,
    pub durability: Option<f64>,
}

/// Text and when it was set.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timed {
    pub text: String,
    pub born: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudTitle {
    /// Identity of the controller request that created this title.
    pub creation_id: u64,
    pub title: String,
    pub subtitle: String,
    pub fade_in: f64,
    pub stay: f64,
    pub fade_out: f64,
    pub born: f64,
}

/// The sidebar body's share of the text-background opacity its title band shows in full.
const SIDEBAR_BODY_OPACITY: f64 = 0.8;

/// The displayed sidebar objective, rows already sorted and formatted.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sidebar {
    pub title: String,
    pub rows: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BossBar {
    pub name: String,
    pub progress: f64,
    /// `#rrggbb` tint of the filled bar.
    pub color: String,
    /// Segments the bar's overlay divides it into (0 for a plain bar); not a
    /// vanilla binding: the built-in Java pack reads it as `#bar_notches`.
    pub notches: u32,
}

/// The HUD's screen context: `base` with the edition and editor flags the
/// templates' `ignored`/`requires` read.
pub fn hud_context(base: &Context) -> Context {
    base.clone()
        .with_flag("education_edition", false)
        .with_flag("is_editor_mode_enabled", false)
        .with_flag("compress_hud_width", false)
}

/// Internal source of a factory label whose text was substituted during resolution.
pub(crate) const TEXT_SOURCE: &str = "__hud_text_source";
/// Source bits for the control's own bag, including intermediate view properties.
pub(crate) const BAG_TEXT_SOURCES: &str = "__hud_bag_text_sources";
/// Source bits for properties a factory panel passes on to its descendants.
pub(crate) const CHILD_TEXT_SOURCES: &str = "__hud_child_text_sources";
const TITLE_CLOCK: &str = "hud_title_text";
const ACTIONBAR_CLOCK: &str = "hud_actionbar_text";
const ITEM_NAME_CLOCK: &str = "item_name_text";
/// The popup's control name, `$destroy_id` and fade clock.
const POPUP_CLOCK: &str = "popup_item_text";
/// The jukebox popup's control name, `$destroy_id` and fade clock.
const JUKEBOX_CLOCK: &str = "popup_jukebox_text";
/// The tip text's own fade clock, named by `hud_tip_text`'s `$destroy_id`.
const TIP_CLOCK: &str = "popup_tip_text";

/// The globals the controller answers with server texts, for any control to bind.
const TITLE_BINDING: &str = "#hud_title_text_string";
const SUBTITLE_BINDING: &str = "#hud_subtitle_text_string";
const TIP_BINDING: &str = "#tip_text";
const ITEM_BINDING: &str = "#item_text";
const JUKEBOX_BINDING: &str = "#jukebox_text";

/// One server text, as the HUD controller hands it to the templates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HudText {
    Title,
    Subtitle,
    ActionBar,
    Tip,
    Popup,
    JukeboxPopup,
}

impl HudText {
    /// The global this text is bound from; the action bar only reaches its own instance.
    pub fn binding(self) -> Option<&'static str> {
        match self {
            Self::Title => Some(TITLE_BINDING),
            Self::Subtitle => Some(SUBTITLE_BINDING),
            Self::ActionBar => None,
            Self::Tip => Some(TIP_BINDING),
            Self::Popup => Some(ITEM_BINDING),
            Self::JukeboxPopup => Some(JUKEBOX_BINDING),
        }
    }

    /// The server text supplied by this controller property, if any.
    pub(crate) fn from_binding(name: &str) -> Option<Self> {
        match name {
            TITLE_BINDING => Some(Self::Title),
            SUBTITLE_BINDING => Some(Self::Subtitle),
            TIP_BINDING => Some(Self::Tip),
            ITEM_BINDING => Some(Self::Popup),
            JUKEBOX_BINDING => Some(Self::JukeboxPopup),
            _ => None,
        }
    }

    /// Factory expressions may combine several channels in one resolved label.
    pub(crate) fn source_bit(self) -> u8 {
        1 << (self as u8)
    }

    /// Only the HUD controller's own creation supplies these variables.
    pub(crate) fn factory_channel(clock: &str, variable: &str) -> Option<Self> {
        match (clock, variable) {
            (TITLE_CLOCK, "title_text") => Some(Self::Title),
            (TITLE_CLOCK, "subtitle_text") => Some(Self::Subtitle),
            (ACTIONBAR_CLOCK, "actionbar_text") => Some(Self::ActionBar),
            _ => None,
        }
    }
}

/// When the title, action bar, and item name were last set, the clocks their
/// fades read at paint time (so a re-send does not re-bind the screen).
pub fn hud_clocks(model: &HudModel) -> std::collections::BTreeMap<String, f64> {
    [
        (TITLE_CLOCK, model.title.as_ref().map(|title| title.born)),
        (
            ACTIONBAR_CLOCK,
            model.actionbar.as_ref().map(|bar| bar.born),
        ),
        (
            ITEM_NAME_CLOCK,
            model.item_name.as_ref().map(|item| item.born),
        ),
        (POPUP_CLOCK, model.popup.as_ref().map(|popup| popup.born)),
        (TIP_CLOCK, model.tip.as_ref().map(|tip| tip.born)),
        (
            JUKEBOX_CLOCK,
            model.jukebox_popup.as_ref().map(|popup| popup.born),
        ),
    ]
    .into_iter()
    .filter_map(|(clock, born)| Some((clock.to_owned(), born?)))
    .collect()
}

/// Map `model` onto the HUD templates' bindings.
pub fn hud_data_source(model: &HudModel) -> DataSource {
    let mut data = DataSource::new();
    data.set_strict(true);
    for write in HUD_PARTS {
        write(&mut data, model, None);
    }
    data
}

/// Independent groups of HUD bindings whose construction inputs changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HudChanges {
    pub status: bool,
    pub hotbar: bool,
    pub text: bool,
    pub chat: bool,
    pub sidebar: bool,
    pub boss_bars: bool,
    pub world_text: bool,
}

impl HudChanges {
    /// Number of independently constructed HUD binding groups.
    pub const COUNT: usize = 7;

    /// Refreshes every component, including after a session or catalog replacement.
    pub const ALL: Self = Self {
        status: true,
        hotbar: true,
        text: true,
        chat: true,
        sidebar: true,
        boss_bars: true,
        world_text: true,
    };

    /// Construction flags in the same order as the HUD's binding writers.
    pub const fn components(self) -> [bool; Self::COUNT] {
        [
            self.status,
            self.hotbar,
            self.text,
            self.chat,
            self.sidebar,
            self.boss_bars,
            self.world_text,
        ]
    }
}

type Writer = fn(&mut DataSource, &HudModel, Option<&DataSource>);
const HUD_PARTS: [Writer; HudChanges::ALL.components().len()] = [
    status_data,
    hotbar_data,
    text_data,
    chat_data,
    sidebar_data,
    boss_data,
    world_data,
];

/// Retains component ownership and shares the unchanged published binding bags.
#[derive(Default)]
pub struct HudBindings {
    parts: [PartKeys; HUD_PARTS.len()],
    data: std::sync::Arc<DataSource>,
    initialized: bool,
}

impl HudBindings {
    /// Rebuilds only affected binding groups and removes bindings retired by those groups.
    pub fn update(&mut self, model: &HudModel, changes: HudChanges) -> std::sync::Arc<DataSource> {
        let changes = if self.initialized {
            changes
        } else {
            HudChanges::ALL
        };
        if changes.components().into_iter().any(|changed| changed) {
            let data = std::sync::Arc::make_mut(&mut self.data);
            data.set_strict(true);
            for ((part, changed), write) in self
                .parts
                .iter_mut()
                .zip(changes.components())
                .zip(HUD_PARTS)
            {
                if changed {
                    let mut next = DataSource::new();
                    write(&mut next, model, Some(data));
                    replace_part(data, part, next);
                }
            }
            self.initialized = true;
        }
        std::sync::Arc::clone(&self.data)
    }

    /// Applies the interface opacity without rebuilding the HUD collections.
    pub fn set_opacity(&mut self, opacity: i32) -> std::sync::Arc<DataSource> {
        let data = std::sync::Arc::make_mut(&mut self.data);
        data.set_global("#hud_alpha", Scalar::Num(f64::from(opacity) / 100.0));
        data.set_global("#hud_propagate_alpha", Scalar::Bool(true));
        std::sync::Arc::clone(&self.data)
    }

    /// Binds over what the HUD's own controls wrote into their bags, such as a toggle's state.
    pub fn set_components(&mut self, components: &crate::Components) -> std::sync::Arc<DataSource> {
        if !self.data.components.same_bindings(components) {
            std::sync::Arc::make_mut(&mut self.data).set_components(components.clone());
        }
        std::sync::Arc::clone(&self.data)
    }
}

/// Names owned by a component, derived from the bindings it actually writes.
#[derive(Default)]
struct PartKeys {
    globals: Vec<String>,
    collections: Vec<String>,
    collection_defaults: Vec<String>,
    factories: Vec<String>,
}

/// Replaces a component's namespaces, moving values without cloning its strings or feeds.
fn replace_part(data: &mut DataSource, keys: &mut PartKeys, next: DataSource) {
    macro_rules! replace {
        ($($field:ident),+) => {$(
            if keys.$field.len() != next.$field.len() || keys.$field.iter().any(|key| data.$field.get(key) != next.$field.get(key)) {
                let bag = Arc::make_mut(&mut data.$field);
                for key in keys.$field.drain(..) { bag.remove(&key); }
                keys.$field.extend(next.$field.keys().cloned());
                bag.extend(Arc::unwrap_or_clone(next.$field));
            }
        )+};
    }
    replace!(globals, collections, collection_defaults, factories);
}

/// Writes visibility and numeric status bindings.
fn status_data(data: &mut DataSource, model: &HudModel, _: Option<&DataSource>) {
    // Unbound flags read as false, as the controller answers them.
    data.set_strict(true);
    let flag = |data: &mut DataSource, name: &str, value: bool| {
        data.set_global(name, Scalar::Bool(value));
    };
    for (name, value) in [
        ("#hud_visible", true),
        ("#hud_visible_centered", !model.hide_centered),
        ("#hud_visible_centered_gui_elements", !model.hide_centered),
        ("#show_survival_ui", model.survival_ui),
        // Older pack HUDs gate both their status rows and hotbar on these names.
        ("#is_not_creative_mode", model.survival_ui),
        ("#is_creative_mode", !model.survival_ui && !model.spectator),
        (
            "#is_armor_visible",
            model.armor_visible && model.survival_ui,
        ),
        ("#hotbar_visible", model.hotbar_visible),
        (
            "#inventory_touch_button",
            model.touch_inventory && model.hotbar_visible,
        ),
        (
            "#hotbar_elipses_right_visible",
            model.touch_inventory && model.hotbar_visible,
        ),
        ("#hotbar_elipses_left_visible", false),
        ("#hotbar_with_xp_bar", model.xp_bar),
        ("#stamina_visible", model.stamina_visible),
        ("#hotbar_with_locator_bar", model.locator_bar),
        ("#hotbar_no_xp_bar", !model.xp_bar && !model.locator_bar),
        (
            "#level_number_visible",
            (model.xp_bar || (model.locator_bar && model.survival_ui)) && model.level > 0,
        ),
        ("#is_spectator_mode", model.spectator),
        ("#survival_horse_hearts", model.riding_hearts),
        (
            "#is_not_riding_bubbles",
            model.bubbles_visible && !model.riding_hearts,
        ),
        (
            "#is_riding_bubbles",
            model.bubbles_visible && model.riding_hearts,
        ),
        ("#paper_doll_visible", model.paper_doll),
        ("#status_effects_visible", model.effects_visible),
    ] {
        flag(data, name, value);
    }
    data.set_global("#hud_alpha", Scalar::Num(1.0));
    // Both bars bind a clip ratio: the fraction clipped away.
    data.set_global(
        "#exp_progress",
        Scalar::Num(1.0 - model.exp_progress.clamp(0.0, 1.0)),
    );
    data.set_global(
        "#stamina_progress",
        Scalar::Num(1.0 - model.stamina_progress.clamp(0.0, 1.0)),
    );
    data.set_global(
        "#stamina_cap",
        Scalar::Num(1.0 - model.stamina_cap.clamp(0.0, 1.0)),
    );
    data.set_global("#level_number", Scalar::Text(model.level.to_string()));
    data.set_global("#gamertag", Scalar::Text(String::new()));
}

/// Writes item cells and their matching icon references.
fn hotbar_data(data: &mut DataSource, model: &HudModel, _: Option<&DataSource>) {
    data.set_grid_dimensions("#hotbar_grid_dimensions", [model.hotbar.len() as u32, 1]);
    data.set_collection("hotbar_items", model.hotbar.iter().map(slot_item).collect());
    data.set_global(
        "#offhand_visible",
        Scalar::Bool(model.offhand.is_some() && model.hotbar_visible),
    );
    data.set_collection(
        "offhand_items",
        model.offhand.iter().map(slot_item).collect(),
    );
    if let Some(buttons) = model.gamepad {
        gamepad_data(data, model, buttons);
    }
}

/// Supplies the HUD's two helper factories, retaining the indices of hidden actions.
fn gamepad_data(data: &mut DataSource, model: &HudModel, buttons: HudGamepad) {
    data.set_global("#is_using_gamepad", Scalar::Bool(true));
    data.set_global("#is_gamepad_tip", Scalar::Bool(true));
    let holding_item = model
        .hotbar
        .iter()
        .any(|slot| slot.selected && slot.count > 0);
    let hidden = || CollectionItem::default().with("#tooltip_visible", Scalar::Bool(false));
    let prompt = |key: &str, icon: Option<&str>| {
        let Some(icon) = icon.filter(|_| model.hotbar_visible) else {
            return hidden();
        };
        CollectionItem::default()
            .with("#tooltip_visible", Scalar::Bool(true))
            .with("#helper_description", Scalar::Text(key.into()))
            .with(
                "#gamepad_button_icon",
                Scalar::Text(format!("textures/ui/{icon}")),
            )
            .with("#gamepad_postfix_text", Scalar::Text(String::new()))
    };
    let left = vec![
        hidden(), // Use
        prompt("hudScreen.tooltip.emote", buttons.emote),
        prompt(
            "hudScreen.tooltip.dropItem",
            buttons.drop_item.filter(|_| holding_item),
        ),
    ];
    let right = vec![
        hidden(), // Attack
        prompt("hudScreen.tooltip.inventory", buttons.inventory),
        hidden(),
        hidden(),
        hidden(),
    ];
    for (count, collection, rows) in [
        ("#left_helper_count", "left_helper_collection", left),
        ("#right_helper_count", "right_helper_collection", right),
    ] {
        data.set_global(count, Scalar::Num(rows.len() as f64));
        data.set_collection(collection, rows);
    }
}

/// Writes timed text and controller creation identities.
fn text_data(data: &mut DataSource, model: &HudModel, _: Option<&DataSource>) {
    titles(data, model);
    if let Some(tip) = &model.tip {
        data.set_global(TIP_BINDING, Scalar::Text(tip.text.clone()));
        // The tip text's own factory: its `$destroy_id` names the instance the
        // fade removes, and the clock restarts that fade on a re-send.
        data.set_factory(
            "hud_tip_text_factory",
            vec![
                FactoryItem::new("tip_text", tip.born)
                    .clocked(TIP_CLOCK)
                    .named("popup_tip_text"),
            ],
        );
    }
    let mut item_text = Vec::new();
    let item_request = |role: &str, clock: &str| {
        FactoryItem::new(role, 0.0)
            .clocked(clock)
            .named(clock)
            .var("localize", Value::Bool(false))
            .var("show_survival_padding", Value::Bool(model.survival_ui))
            .var(
                "item_text_background_alpha",
                Value::from(model.text_background_alpha),
            )
    };
    let popup_request = |role: &str, clock: &str| {
        item_request(role, clock)
            .var("destroy_id", Value::from(clock))
            .var("show_text_background", Value::Bool(true))
    };
    if let Some(popup) = &model.popup {
        data.set_global(ITEM_BINDING, Scalar::Text(popup.text.clone()));
        item_text.push(popup_request("item_text", POPUP_CLOCK));
    } else if let Some(item) = &model.item_name {
        data.set_global(ITEM_BINDING, Scalar::Text(item.text.clone()));
        item_text.push(item_request("item_text", ITEM_NAME_CLOCK));
    }
    if let Some(popup) = &model.jukebox_popup {
        data.set_global(JUKEBOX_BINDING, Scalar::Text(popup.text.clone()));
        item_text.push(popup_request("jukebox_text", JUKEBOX_CLOCK));
    }
    if !item_text.is_empty() {
        data.set_factory("item_text_factory", item_text);
    }
}

/// Writes the bounded chat notification collection and factory instances.
fn chat_data(data: &mut DataSource, model: &HudModel, old: Option<&DataSource>) {
    data.set_global("#chat_visible", Scalar::Bool(model.chat_visible));
    data.set_global(
        crate::vanilla::Binding::EditorChatVisible.as_str(),
        Scalar::Bool(model.chat_visible),
    );
    data.set_global(
        crate::vanilla::Binding::EditorChatLayoutActive.as_str(),
        Scalar::Bool(false),
    );
    data.set_global(
        crate::vanilla::Binding::EditorChatOffset.as_str(),
        Scalar::Json(serde_json::json!([0, 0])),
    );
    if model.chat_visible {
        text_rows(
            data,
            old,
            "chat_text_grid",
            "#chat_text",
            model.chat.iter().map(|line| &line.text),
        );
        let prior = old.and_then(|old| old.factories.get("chat_item_factory"));
        let style = [
            ("chat_item_lifetime", Value::from(model.chat_lifetime)),
            (
                "chat_background_opacity",
                Value::from(model.chat_background_opacity),
            ),
            ("chat_font_type", Value::from("default")),
            (
                "chat_font_scale_factor",
                Value::from(model.chat_text.font_scale),
            ),
            (
                "chat_line_spacing",
                Value::from(model.chat_text.line_spacing),
            ),
        ];
        let prior = prior.filter(|items| {
            items.get(0).is_some_and(|item| {
                style
                    .iter()
                    .all(|(name, value)| item.vars.get(*name) == Some(value))
            })
        });
        let chat = model
            .chat
            .iter()
            .enumerate()
            .map(|(index, line)| {
                if let Some(item) = prior.and_then(|items| items.row(index))
                    && item.born == line.born
                    && matches!(item.values.get("#text"), Some(Scalar::Text(text)) if text == &line.text)
                {
                    return Arc::clone(item);
                }
                let item = FactoryItem::new("chat_item", line.born)
                    .named("chat_grid_item")
                    .at("chat_text_grid", index)
                    .value("#text", Scalar::Text(line.text.clone()));
                Arc::new(style.iter().fold(item, |item, (key, value)| item.var(*key, value.clone())))
            })
            .collect();
        data.set_shared_factory("chat_item_factory", chat);
    }
}

/// Writes the already ordered sidebar projection.
fn sidebar_data(data: &mut DataSource, model: &HudModel, old: Option<&DataSource>) {
    data.set_global(
        "#scoreboard_sidebar_visible",
        Scalar::Bool(model.sidebar.is_some()),
    );
    sidebar(data, model.sidebar.as_ref(), old);
}

/// Writes the stable visible boss-bar stack.
fn boss_data(data: &mut DataSource, model: &HudModel, _: Option<&DataSource>) {
    boss_bars(data, &model.boss_bars);
}

/// Writes translated world text and its background setting.
fn world_data(data: &mut DataSource, model: &HudModel, _: Option<&DataSource>) {
    for (line, visible, text) in [
        (
            &model.player_position,
            "#player_position_visible",
            "#player_position_text",
        ),
        (
            &model.days_played,
            "#number_of_days_played_visible",
            "#number_of_days_played_text",
        ),
    ] {
        data.set_global(visible, Scalar::Bool(line.is_some()));
        if let Some(line) = line {
            data.set_global(text, Scalar::Text(line.clone()));
        }
    }
    let alpha = model.text_background_alpha;
    for (name, opacity) in [
        ("#hud_text_background_alpha", alpha),
        (
            "#objective_background_opacity",
            alpha * SIDEBAR_BODY_OPACITY,
        ),
        ("#scoreboard_objective_background_opacity", alpha),
    ] {
        data.set_global(name, Scalar::Num(opacity));
    }
}

fn slot_item(slot: &HudSlot) -> CollectionItem {
    CollectionItem::default()
        // Retained bindings keep an unanswered value. Null explicitly clears
        // our optional icon reference; it is not a native numeric item sentinel.
        .with(
            "#item_renderer_data",
            slot.icon
                .map_or(Scalar::Json(Value::Null), |icon| Scalar::Num(icon as f64)),
        )
        // Packs key per-item overlays on this; vanilla answers -1 for an empty cell.
        .with(
            "#item_id_aux",
            Scalar::Int(i64::from(slot.id_aux.unwrap_or(-1))),
        )
        .with("#slot_selected", Scalar::Bool(slot.selected))
        .with(
            "#inventory_stack_count",
            Scalar::Text(if slot.count > 1 {
                slot.count.to_string()
            } else {
                String::new()
            }),
        )
        .with("#stack_count_visible", Scalar::Bool(slot.count > 1))
        .with(
            "#item_durability_visible",
            Scalar::Bool(slot.durability.is_some()),
        )
        .with("#item_durability_total_amount", Scalar::Num(1000.0))
        .with(
            "#item_durability_current_amount",
            Scalar::Num(slot.durability.unwrap_or(1.0).clamp(0.0, 1.0) * 1000.0),
        )
        .with("#item_storage_visible", Scalar::Bool(false))
}

#[cfg(test)]
mod tests;

fn titles(data: &mut DataSource, model: &HudModel) {
    data.set_global(
        TITLE_BINDING,
        Scalar::Text(model.title_text.clone().unwrap_or_else(|| {
            model
                .title
                .as_ref()
                .map_or_else(String::new, |title| title.title.clone())
        })),
    );
    data.set_global(
        SUBTITLE_BINDING,
        Scalar::Text(model.subtitle_text.clone().unwrap_or_else(|| {
            model
                .title
                .as_ref()
                .map_or_else(String::new, |title| title.subtitle.clone())
        })),
    );
    // The controller creates neither control for an empty text, so a subtitle alone draws nothing.
    if let Some(title) = model.title.as_ref().filter(|title| !title.title.is_empty()) {
        data.set_factory(
            "hud_title_text_factory",
            vec![
                FactoryItem::new("hud_title_text", 0.0)
                    .identified(title.creation_id)
                    .clocked(TITLE_CLOCK)
                    .named("hud_title_text")
                    .var("title_fade_in_time", Value::from(title.fade_in))
                    .var("title_stay_time", Value::from(title.stay))
                    .var("title_fade_out_time", Value::from(title.fade_out))
                    .var(
                        "subtitle_initially_visible",
                        Value::Bool(!title.subtitle.is_empty()),
                    )
                    .var("title_alpha", Value::from(model.text_background_alpha))
                    // The controller drops the shadow once the background shows.
                    .var(
                        "title_shadow",
                        Value::Bool(model.text_background_alpha < 0.5),
                    )
                    .var("title_text", Value::from(title.title.clone()))
                    .var("subtitle_text", Value::from(title.subtitle.clone())),
            ],
        );
    }
    if let Some(bar) = model.actionbar.as_ref().filter(|bar| !bar.text.is_empty()) {
        data.set_factory(
            "hud_actionbar_text_factory",
            vec![
                FactoryItem::new("hud_actionbar_text", 0.0)
                    .identified(model.actionbar_creation_id.unwrap_or(bar.born.to_bits()))
                    .clocked(ACTIONBAR_CLOCK)
                    .named("hud_actionbar_text")
                    .var("actionbar_text", Value::from(bar.text.clone()))
                    .var(
                        "actionbar_text_background_alpha",
                        Value::from(model.text_background_alpha),
                    ),
            ],
        );
    }
}

fn sidebar(data: &mut DataSource, sidebar: Option<&Sidebar>, old: Option<&DataSource>) {
    let Some(sidebar) = sidebar else {
        return;
    };
    data.set_global(
        "#objective_sidebar_name",
        Scalar::Text(sidebar.title.clone()),
    );
    data.set_global(
        "#scoreboard_sidebar_size",
        Scalar::Num(sidebar.rows.len() as f64),
    );
    text_rows(
        data,
        old,
        "scoreboard_players",
        "#player_name_sidebar",
        sidebar.rows.iter().map(|row| &row.0),
    );
    text_rows(
        data,
        old,
        "scoreboard_scores",
        "#player_score_sidebar",
        sidebar.rows.iter().map(|row| &row.1),
    );
}

fn text_rows<'a>(
    data: &mut DataSource,
    old: Option<&DataSource>,
    name: &str,
    key: &str,
    texts: impl Iterator<Item = &'a String>,
) {
    let prior = old.and_then(|old| old.collections.get(name));
    let rows = texts
        .enumerate()
        .map(|(index, text)| {
            if let Some(row) = prior.and_then(|rows| rows.row(index))
                && matches!(row.values.get(key),Some(Scalar::Text(value)) if value == text)
            {
                return Arc::clone(row);
            }
            Arc::new(CollectionItem::default().with(key, Scalar::Text(text.clone())))
        })
        .collect();
    data.set_shared_rows(name, rows);
}

/// A `#rrggbb` tint as the `[r, g, b, a]` array a colour binding answers; other
/// text stays text.
fn color_array(color: &str) -> Scalar {
    match crate::emit::color_value(&Value::String(color.to_owned())) {
        Some(rgba) => Scalar::Json(Value::Array(
            rgba.iter()
                .map(|channel| Value::from(f64::from(*channel) / 255.0))
                .collect(),
        )),
        None => Scalar::Text(color.to_owned()),
    }
}

fn boss_bars(data: &mut DataSource, bars: &[BossBar]) {
    data.set_grid_dimensions("#boss_grid_dimension", [1, bars.len() as u32]);
    // Fixed-capacity grids still query unused boss slots.
    data.set_collection_defaults(
        "boss_bars",
        [
            ("#bar_visible".to_owned(), Scalar::Bool(false)),
            ("#bossName".to_owned(), Scalar::Text(String::new())),
        ]
        .into(),
    );
    data.set_collection(
        "boss_bars",
        bars.iter()
            .map(|bar| {
                CollectionItem::default()
                    .with("#bar_visible", Scalar::Bool(true))
                    .with("#bossName", Scalar::Text(bar.name.clone()))
                    .with(
                        "#progress_percentage",
                        Scalar::Num(1.0 - bar.progress.clamp(0.0, 1.0)),
                    )
                    .with("#bar_color", color_array(&bar.color))
                    .with("#bar_notches", Scalar::Num(f64::from(bar.notches)))
            })
            .collect(),
    );
}

#[cfg(test)]
mod retained_tests;
