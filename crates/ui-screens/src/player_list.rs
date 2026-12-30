//! Momentary Java-style roster, rendered independently of server HUD replacements.

use std::{collections::BTreeMap, fmt::Write, sync::Arc};

use json_ui::{Catalog, CollectionItem, Context, DataSource, Scalar, ViewState};
use render_model::actor::skin_portrait::PendingPortrait;
use ui::FONT_DESIGN_PIXEL_TEXELS;
use ui_engine::{
    cached_screen::CachedScreen,
    engine::{
        Canvas, FormEngine, ScreenArt,
        screen::{CustomDraw, CustomRenderer, PaintError, PaintFrame},
    },
};

use crate::contributor_badge::{self, CONTRIBUTOR_BADGE};

const MAX_PLAYERS: usize = 80;
const MAX_ROWS: usize = 20;
const ROW_HEIGHT: f64 = 9.0;
const SCREEN: &str = "cinnabar_tab.screen";
/// The roster badge's built-in texture path.
pub const CINNABAR_BADGE: &str = "textures/ui/cinnabar_badge";
/// Original gem pixels shared by tab-list and world-space name-tag atlases.
pub const CINNABAR_BADGE_PNG: &[u8] =
    include_bytes!("../../../assets/java-hud/textures/ui/cinnabar_badge.png");
/// The unverified badge's built-in texture path.
pub const UNVERIFIED_BADGE: &str = "textures/ui/cinnabar_unverified_badge";
/// The gem drawn in grey, for a build that did not prove release CI made it.
pub const UNVERIFIED_BADGE_PNG: &[u8] =
    include_bytes!("../../../assets/java-hud/textures/ui/cinnabar_unverified_badge.png");
/// Width a badged cell reserves beside its name.
const BADGE_WIDTH: f64 = 9.0;
/// Eight GUI pixels of face plus the gap before the name.
const HEAD_WIDTH: f64 = 9.0;

/// Which badge marks a player reported as using Cinnabar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    Gem,
    Contributor,
    /// The build did not prove release CI made it, which includes every build from source.
    Unverified,
}

/// One roster entry as the tab list draws it; the badge belongs to this entry, not its name.
#[derive(Clone, Debug, PartialEq)]
pub struct RosterRow {
    pub name: Arc<str>,
    pub badge: Option<Badge>,
    /// Mod spans beside the name; spans placed above follow it, as a row has no line above.
    pub annotation: Option<Arc<ui::mod_presentation::Spans>>,
    /// The head for this UUID; Steve shows while it is absent, unusable or still drawing.
    pub portrait: Option<PendingPortrait>,
}

/// Inputs that invalidate the roster's prepared geometry and bindings.
#[derive(Clone, Copy, PartialEq)]
struct Geometry {
    root: [f64; 2],
    px: f32,
    language: [usize; 3],
    badge: bool,
    top_inset: f32,
}

/// The roster screen over its own bundled catalog, rebound only when the rows change.
pub struct PlayerList {
    catalog: Arc<Catalog>,
    screen: CachedScreen,
    rows: Vec<RosterRow>,
    drawn_portraits: usize, // finished heads among `rows` when they were last bound
    total: usize,
    data: Arc<DataSource>,
    dimensions: [usize; 2],
    geometry: Option<Geometry>,
    badge_frame: u32,
    header_source: String,
    header: String,
    context: Context,
    portraits: BTreeMap<String, render_model::UiTexturePage>,
    heads: Vec<String>,
}

impl PlayerList {
    fn new() -> Self {
        Self {
            catalog: Arc::new(
                Catalog::from_files([
                    ("ui/_global_variables.json", &b"{}"[..]),
                    (
                        "ui/_ui_defs.json",
                        &br#"{"ui_defs":["ui/player_list.json"]}"#[..],
                    ),
                    (
                        "ui/player_list.json",
                        &include_bytes!("../../../assets/java-hud/ui/player_list.json")[..],
                    ),
                ])
                .expect("bundled player-list JSON must be valid"),
            ),
            screen: CachedScreen::default(),
            rows: Vec::new(),
            drawn_portraits: 0,
            total: 0,
            data: Arc::default(),
            dimensions: [0, 0],
            geometry: None,
            badge_frame: 0,
            header_source: String::new(),
            header: String::new(),
            context: Context::default(),
            portraits: BTreeMap::new(),
            heads: Vec::new(),
        }
    }

    /// Chooses the sparkle frame that contributors' badges draw at.
    pub fn set_badge_frame(&mut self, frame: u32) {
        self.badge_frame = frame;
    }

    /// Updates the optional level heading without rebuilding unchanged player portraits.
    pub fn set_header(&mut self, header: &str) {
        if self.header_source == header {
            return;
        }
        self.header_source = header.to_owned();
        self.header = header.split_whitespace().collect::<Vec<_>>().join(" ");
        self.geometry = None;
        self.bind_header();
    }

    /// Publishes the heading independently from roster changes.
    fn bind_header(&mut self) {
        let data = Arc::make_mut(&mut self.data);
        data.set_global("#server_header", Scalar::Text(self.header.clone()));
        data.set_global(
            "#server_header_visible",
            Scalar::Bool(!self.header.is_empty()),
        );
    }

    /// The vertical space reserved only when a level name is available.
    fn header_height(&self) -> f64 {
        if self.header.is_empty() {
            0.0
        } else {
            ROW_HEIGHT + 4.0
        }
    }

    /// The displayed count includes the existing visible-roster disclosure.
    fn title(&self) -> String {
        if self.total > MAX_PLAYERS {
            format!("Online players: {} (first {MAX_PLAYERS})", self.total)
        } else {
            format!("Online players: {}", self.total)
        }
    }

    /// The leading `players` that the list has room to draw.
    pub fn shown(players: &[RosterRow]) -> &[RosterRow] {
        &players[..players.len().min(MAX_PLAYERS)]
    }

    fn refresh(&mut self, players: &[RosterRow], rows: usize) -> [usize; 2] {
        let shown = Self::shown(players);
        let columns = shown.len().div_ceil(rows).max(1);
        let rows = shown.len().div_ceil(columns).max(1);
        let drawn_portraits = finished_portraits(shown);
        if self.rows != shown
            || self.drawn_portraits != drawn_portraits
            || self.total != players.len()
            || self.dimensions != [columns, rows]
        {
            let mut portraits = BTreeMap::new();
            self.heads = shown
                .iter()
                .map(|row| {
                    let image = (row.portrait.as_ref())
                        .and_then(PendingPortrait::page)
                        .cloned()
                        .unwrap_or_else(steve_portrait);
                    let key = portrait_key(&image);
                    portraits.entry(key.clone()).or_insert(image);
                    key
                })
                .collect();
            self.drawn_portraits = drawn_portraits;
            self.portraits = portraits;
            self.rows = shown.to_vec();
            self.total = players.len();
            self.dimensions = [columns, rows];
            self.geometry = None;
            let mut data = DataSource::new();
            let title = self.title();
            data.set_global("#online_title", Scalar::Text(title));
            data.set_grid_dimensions("#players_dimensions", [columns as u32, rows as u32]);
            self.data = Arc::new(data);
            self.bind_header();
        }
        [columns, rows]
    }

    /// Binds names and independently tinted annotation spans after the measured column width
    /// is known. Spans keep their width before the name when the column is narrow.
    fn bind_rows(&mut self, width: f64, text: &dyn json_ui::TextMeasure) {
        let [columns, rows] = self.dimensions;
        let cells = (0..rows).flat_map(|row| (0..columns).map(move |col| col * rows + row));
        let entries = cells
            .map(|index| {
                let row = self.rows.get(index);
                let badge = row.and_then(|row| row.badge);
                let still = match badge {
                    Some(Badge::Gem) => CINNABAR_BADGE,
                    Some(Badge::Unverified) => UNVERIFIED_BADGE,
                    Some(Badge::Contributor) | None => "",
                };
                let annotation = row.and_then(|row| row.annotation.as_deref());
                let widths = row.map(|row| row_widths(row, text)).unwrap_or_default();
                let mut remaining = (width
                    - 8.
                    - HEAD_WIDTH
                    - if row.is_some_and(|row| row.badge.is_some()) {
                        BADGE_WIDTH
                    } else {
                        0.
                    })
                .max(0.);
                let spans = widths.spans.map(|span| {
                    let span = span.min(remaining);
                    remaining -= span;
                    span
                });
                let space = widths.space.min(remaining);
                let name = widths.name.min(remaining - space);
                let before = annotation.is_some_and(|annotation| {
                    annotation.position == ui::mod_presentation::SpanPosition::Before
                });
                let spans_width: f64 = spans.iter().sum();
                let name_x = 2. + HEAD_WIDTH + if before { spans_width + space } else { 0. };
                let mut span_x = 2. + HEAD_WIDTH + if before { 0. } else { name + space };
                let mut item = CollectionItem::default()
                    .with(
                        "#player_name",
                        Scalar::Text(row.map_or_else(String::new, |row| row.name.to_string())),
                    )
                    .with("#row_visible", Scalar::Bool(row.is_some()))
                    .with(
                        "#player_head",
                        Scalar::Text(self.heads.get(index).cloned().unwrap_or_default()),
                    )
                    .with("#cinnabar_badge", Scalar::Bool(!still.is_empty()))
                    .with("#cinnabar_badge_texture", Scalar::Text(still.to_owned()))
                    .with(
                        "#cinnabar_contributor_badge",
                        Scalar::Bool(badge == Some(Badge::Contributor)),
                    )
                    .with(
                        "#name_offset",
                        Scalar::Json(serde_json::json!([name_x, 0.])),
                    )
                    .with("#name_width", Scalar::Num(name));
                for (slot, width) in spans.into_iter().enumerate() {
                    let span = annotation.and_then(|annotation| annotation.spans.get(slot));
                    let color = span.map_or([1.; 4], |span| span.color);
                    item = item
                        .with(
                            format!("#span_{slot}_text"),
                            Scalar::Text(
                                span.map_or_else(String::new, |span| span.text.to_string()),
                            ),
                        )
                        .with(
                            format!("#span_{slot}_offset"),
                            Scalar::Json(serde_json::json!([span_x, 0.])),
                        )
                        .with(format!("#span_{slot}_width"), Scalar::Num(width))
                        .with(
                            format!("#span_{slot}_color"),
                            Scalar::Json(serde_json::json!(color.map(f64::from))),
                        )
                        .with(
                            format!("#span_{slot}_alpha"),
                            Scalar::Num(f64::from(color[3])),
                        );
                    span_x += width;
                }
                item
            })
            .collect();
        Arc::make_mut(&mut self.data).set_collection("online_players", entries);
    }
}

/// Measured widths of one row's name, each annotation span slot and the gap between them.
#[derive(Default)]
struct RowWidths {
    name: f64,
    spans: [f64; ui::mod_presentation::MAX_ANNOTATION_SPANS],
    space: f64,
}

impl RowWidths {
    /// The unclipped width of the whole row.
    fn total(&self) -> f64 {
        self.name + self.spans.iter().sum::<f64>() + self.space
    }
}

/// Shares actual font measurements between column sizing and clipped row placement.
fn row_widths(row: &RosterRow, text: &dyn json_ui::TextMeasure) -> RowWidths {
    let mut widths = RowWidths {
        name: text.extent(&row.name)[0],
        ..Default::default()
    };
    if let Some(annotation) = &row.annotation {
        for (width, span) in widths.spans.iter_mut().zip(&annotation.spans) {
            *width = text.extent(&span.text)[0];
        }
        widths.space = text.extent(" ")[0];
    }
    widths
}

/// Rows whose head a worker finished drawing.
fn finished_portraits(rows: &[RosterRow]) -> usize {
    (rows.iter())
        .filter(|row| row.portrait.as_ref().is_some_and(PendingPortrait::finished))
        .count()
}

/// Atlas namespace owned by the roster's prepared portrait textures.
pub const PORTRAIT_RASTER_NAMESPACE: &str = "client-raster:tab-head/";

/// Equal portraits share one atlas allocation, including every Steve fallback row.
fn portrait_key(image: &render_model::UiTexturePage) -> String {
    let [width, height] = image.dimensions();
    let mut key = format!("{PORTRAIT_RASTER_NAMESPACE}{width}x{height}/");
    for byte in image.identity() {
        write!(key, "{byte:02x}").expect("writing into a String");
    }
    key
}

impl Default for PlayerList {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerList {
    /// Paints the roster inside a clear vertical region in logical pixels.
    pub fn paint(
        &mut self,
        engine: &FormEngine,
        players: &[RosterRow],
        frame: &mut PaintFrame<'_>,
        available_y: std::ops::Range<f32>,
    ) -> Result<(), PaintError> {
        let px = frame.metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        let language = frame.language;
        let top_inset = available_y.start.clamp(0., frame.content[1]);
        let bottom = available_y.end.clamp(top_inset, frame.content[1]);
        let max_rows = ((f64::from((bottom - top_inset) / px) - 40.0 - self.header_height())
            / ROW_HEIGHT)
            .floor()
            .clamp(1.0, MAX_ROWS as f64) as usize;
        let [columns, rows] = self.refresh(players, max_rows);
        let renderers: &mut [&mut dyn CustomRenderer] = &mut [&mut ContributorBadge {
            frame: self.badge_frame,
        }];
        engine
            .textures
            .lock()
            .set_client_rasters(PORTRAIT_RASTER_NAMESPACE, &self.portraits);
        let frame = &mut frame.with_renderers(renderers);
        engine.draw(ScreenArt::default(), frame, |env, root| {
            let badge = self.rows.iter().any(|row| row.badge.is_some());
            let geometry = Geometry {
                root,
                px,
                language,
                badge,
                top_inset,
            };
            if self.geometry != Some(geometry) {
                let widest = self
                    .rows
                    .iter()
                    .map(|row| row_widths(row, env.text).total())
                    .fold(60.0, f64::max);
                let badge_width = if badge { BADGE_WIDTH } else { 0.0 };
                let width = (widest + 8.0 + HEAD_WIDTH + badge_width)
                    .min((root[0] - 8.0).max(1.0) / columns as f64);
                self.bind_rows(width, env.text);
                let title = self.title();
                let panel_width = (width * columns as f64 + 4.0)
                    .max(env.text.extent(&title)[0] + 12.0)
                    .max(env.text.extent(&self.header)[0] + 12.0)
                    .min(root[0]);
                self.context = Context::default()
                    .with_var("top_inset", serde_json::json!(top_inset / px))
                    .with_var("row_height", serde_json::json!(ROW_HEIGHT))
                    .with_var("row_background_height", serde_json::json!(ROW_HEIGHT - 1.0))
                    .with_var("title_top", serde_json::json!(4.0 + self.header_height()))
                    .with_var(
                        "grid_top",
                        serde_json::json!(ROW_HEIGHT + 8.0 + self.header_height()),
                    )
                    .with_var("cell_width", serde_json::json!(width))
                    .with_var("head_size", serde_json::json!(HEAD_WIDTH - 1.0))
                    .with_var("name_offset", serde_json::json!(2.0 + HEAD_WIDTH))
                    .with_var(
                        "name_width",
                        serde_json::json!(format!("100% - {}px", 8.0 + HEAD_WIDTH + badge_width)),
                    )
                    .with_var("panel_width", serde_json::json!(panel_width))
                    .with_var(
                        "panel_height",
                        serde_json::json!(
                            ROW_HEIGHT + 11.0 + self.header_height() + rows as f64 * ROW_HEIGHT
                        ),
                    );
                self.geometry = Some(geometry);
            }
            self.screen.render_shared_with(
                SCREEN,
                &self.catalog,
                &self.context,
                Arc::clone(&self.data),
                (root, px, language),
                env,
                &ViewState::default(),
            )
        })?;
        Ok(())
    }

    /// Whether a head finished since the last paint, which only another paint shows.
    pub fn portraits_waiting(&self) -> bool {
        self.drawn_portraits != finished_portraits(&self.rows)
    }

    /// Bind+layout passes the roster screen ran.
    pub fn passes(&self) -> usize {
        self.screen.passes
    }
}

/// The `custom` control name of a contributor's badge.
const CONTRIBUTOR_RENDERER: &str = "cinnabar_contributor_badge";

/// Draws contributors' badges at one frame of their sparkle, which needs no new layout.
struct ContributorBadge {
    frame: u32,
}

impl CustomRenderer for ContributorBadge {
    fn paint(
        &mut self,
        node: &CustomDraw<'_>,
        canvas: &mut Canvas<'_>,
    ) -> Result<bool, PaintError> {
        if node.renderer != CONTRIBUTOR_RENDERER {
            return Ok(false);
        }
        let [u0, u1] = contributor_badge::span(self.frame);
        let uv = json_ui::UvRect {
            u0,
            v0: 0.0,
            u1,
            v1: 1.0,
        };
        let badge = canvas.sprite(
            CONTRIBUTOR_BADGE,
            uv,
            node.alpha([255; 4]),
            json_ui::SpriteFilter::default(),
        );
        if let Some(badge) = badge {
            canvas.push(badge, node.dest)?;
        }
        Ok(true)
    }

    fn textures<'s>(&'s self, drawn: &dyn Fn(&str) -> bool, texture: &mut dyn FnMut(&'s str)) {
        if drawn(CONTRIBUTOR_RENDERER) {
            texture(CONTRIBUTOR_BADGE);
        }
    }
}

/// Uses the runtime-installed Steve texture, with the existing diagnostic skin if absent.
fn steve_portrait() -> render_model::UiTexturePage {
    static PORTRAIT: std::sync::OnceLock<render_model::UiTexturePage> = std::sync::OnceLock::new();
    PORTRAIT
        .get_or_init(|| {
            let pixels = render_model::default_actor_skin_rgba8();
            let side =
                render_model::actor_skin_side(&pixels).expect("default skin dimensions") as u32;
            render_model::actor::skin_portrait::extract(&render_api::StandardSkin {
                width: side,
                height: side,
                rgba8: pixels,
                cape: None,
                geometry: None,
            })
            .expect("default skin has a visible face")
        })
        .clone()
}

#[cfg(test)]
mod tests;
