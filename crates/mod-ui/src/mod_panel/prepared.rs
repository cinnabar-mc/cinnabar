//! Local panel routes prepared before frame publication, with bounded retained route caches.

use std::sync::{Arc, Mutex, OnceLock, Weak};

use json_ui::{Catalog, Context, ResolvedControl};
use ui::mod_panel::{Panel, PanelBundle, Surface, ValidPanelBundle, try_map_routes};
use ui_engine::cached_screen::CachedScreen;

use super::{SCREEN, template};

#[cfg(test)]
#[path = "prepared_cache_tests.rs"]
mod cache_tests;

/// The loaded component that owns a prepared panel catalog.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PanelUiOwner {
    /// A component's stable index in the environment-loaded set.
    Environment(usize),
    /// The independently registered component, including all of its replacements.
    Registration(u64),
    /// A trusted packet mod instance belonging to one live network session.
    PacketSession(u64),
}

impl crate::ModUi {
    /// Publishes a worker-prepared panel as one update. Revisions preserve the active
    /// owner's visibility and let the panel retain motion for the same authored screen.
    /// Registration replacement still uses `set_prepared_panel_ui` to retire its old UI.
    pub fn set_prepared_mod_panel(
        &mut self,
        owner: PanelUiOwner,
        prepared: Arc<PreparedPanelUi>,
        panel: &Panel,
    ) -> Result<(), String> {
        let route = prepared.route(panel);
        if route.is_none() {
            return Err("panel does not match its prepared catalog".into());
        }
        panel.validate_values()?;
        if !self
            .prepared_panel_ui
            .get(&owner)
            .is_some_and(|current| Arc::ptr_eq(&current.prepared, &prepared))
        {
            self.prepared_panel_ui
                .insert(owner, PreparedOwner::new(prepared));
        }
        self.set_mod_panel(owner, Some(panel))?;
        if let Some(current) = self.mod_panel.as_mut() {
            current.prepared = route.clone();
            if current.edit.is_none()
                && let Some(route) = route
            {
                current.catalog = Some(Arc::clone(&route.catalog));
            }
        }
        Ok(())
    }

    /// Replaces or removes one owner's catalog without evicting another active owner's routes.
    pub fn set_prepared_panel_ui(
        &mut self,
        owner: PanelUiOwner,
        prepared: Option<Arc<PreparedPanelUi>>,
    ) {
        if self.prepared_panel_ui.get(&owner).is_some_and(|current| {
            prepared
                .as_ref()
                .is_some_and(|prepared| Arc::ptr_eq(&current.prepared, prepared))
        }) {
            return;
        }
        if self
            .mod_panel
            .as_ref()
            .is_some_and(|panel| panel.owner == owner)
        {
            self.mod_panel = None;
        }
        if let Some(prepared) = prepared {
            self.prepared_panel_ui
                .insert(owner, PreparedOwner::new(prepared));
        } else {
            self.prepared_panel_ui.remove(&owner);
        }
    }
}

/// One live owner's immutable routes and lazily rendered screens at their source indexes.
pub(crate) struct PreparedOwner {
    pub(super) prepared: Arc<PreparedPanelUi>,
    pub(super) screens: Vec<Option<CachedScreen>>,
}

impl PreparedOwner {
    /// Derives every cache slot from the owner's immutable route list.
    fn new(prepared: Arc<PreparedPanelUi>) -> Self {
        let screens = prepared.catalog.routes.iter().map(|_| None).collect();
        Self { prepared, screens }
    }

    /// Returns the route's rendered cache, starting from its worker-resolved root on first use.
    pub(super) fn screen(&mut self, route: &PreparedRoute) -> &mut CachedScreen {
        self.screens[route.index].get_or_insert_with(|| route.screen())
    }

    /// Makes every rendered route bind afresh, forgetting values its bindings held on to.
    pub(super) fn restart_bindings(&mut self) {
        for screen in self.screens.iter_mut().flatten() {
            screen.restart_bindings();
        }
    }

    /// Reads an existing route cache without allocating or resolving anything.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn cached_screen(&self, route: &PreparedRoute) -> Option<&CachedScreen> {
        self.screens[route.index].as_ref()
    }
}

/// Immutable catalogs and resolved roots prepared on the local component loading worker.
pub struct PreparedPanelUi {
    catalog: Arc<PreparedCatalog>,
}

/// Resolved route data shared across fresh publishers without sharing rendered owner state.
struct PreparedCatalog {
    bundle: Arc<ValidPanelBundle>,
    routes: Vec<Arc<PreparedRoute>>,
}

/// Keeps prepared immutable catalogs reusable only while a presenter still owns them.
fn catalogs() -> &'static Mutex<Vec<Weak<PreparedCatalog>>> {
    static CATALOGS: OnceLock<Mutex<Vec<Weak<PreparedCatalog>>>> = OnceLock::new();
    CATALOGS.get_or_init(Mutex::default)
}

/// Compares every admitted field; adding a bundle field requires updating this identity.
fn same_bundle(a: &PanelBundle, b: &PanelBundle) -> bool {
    let PanelBundle {
        panel: a_panel,
        surfaces: a_surfaces,
        control_schemas: a_schemas,
    } = a;
    let PanelBundle {
        panel: b_panel,
        surfaces: b_surfaces,
        control_schemas: b_schemas,
    } = b;
    a_panel == b_panel && a_surfaces == b_surfaces && a_schemas == b_schemas
}

/// Reclaims unloaded entries and finds an identical previously validated catalog.
fn cached(
    catalogs: &mut Vec<Weak<PreparedCatalog>>,
    bundle: &PanelBundle,
) -> Option<Arc<PreparedCatalog>> {
    catalogs.retain(|catalog| catalog.strong_count() != 0);
    catalogs
        .iter()
        .filter_map(Weak::upgrade)
        .find(|catalog| same_bundle(&catalog.bundle, bundle))
}

/// A validated static screen route, reusable across scalar-only updates.
pub struct PreparedRoute {
    /// Position in the owning generation's immutable route list.
    index: usize,
    panel: Panel,
    pub(super) catalog: Arc<Catalog>,
    tree: Arc<ResolvedControl>,
}

impl PreparedPanelUi {
    /// Prepares every bounded route once, outside the renderer's frame path.
    pub fn prepare(bundle: Arc<ValidPanelBundle>) -> Result<Arc<Self>, String> {
        if let Some(prepared) = cached(
            &mut catalogs().lock().expect("prepared panel catalogs"),
            &bundle,
        ) {
            return Ok(Arc::new(Self { catalog: prepared }));
        }
        let mut panels: Vec<Panel> = bundle
            .surfaces
            .keys()
            .map(|id| bundle.route_panel(id).expect("validated route"))
            .collect();
        if !panels.iter().any(|panel| {
            template::same_template(panel, &bundle.panel)
                && same_document(&panel.surface, &bundle.panel.surface)
        }) {
            panels.push(bundle.panel.clone());
        }
        let resolved = try_map_routes(&panels, |panel| {
            let catalog = template::catalog(panel, [0.0; 2], None)?;
            let catalog = Arc::new(catalog);
            let resolution = json_ui::resolve(&catalog, SCREEN, &Context::default());
            if !resolution.diagnostics.is_empty() {
                return Err(resolution.diagnostics.join("; "));
            }
            let tree = Arc::new(resolution.control.ok_or("prepared panel root is missing")?);
            Ok((catalog, tree))
        })?;
        let routes = panels
            .into_iter()
            .zip(resolved)
            .enumerate()
            .map(|(index, (panel, (catalog, tree)))| {
                Arc::new(PreparedRoute {
                    index,
                    panel,
                    catalog,
                    tree,
                })
            })
            .collect();
        let mut catalogs = catalogs().lock().expect("prepared panel catalogs");
        if let Some(prepared) = cached(&mut catalogs, &bundle) {
            return Ok(Arc::new(Self { catalog: prepared }));
        }
        let prepared = Arc::new(PreparedCatalog { bundle, routes });
        catalogs.push(Arc::downgrade(&prepared));
        Ok(Arc::new(Self { catalog: prepared }))
    }

    /// Matches only the exact validated source and its original control action schema.
    pub fn route(&self, panel: &Panel) -> Option<Arc<PreparedRoute>> {
        self.catalog
            .routes
            .iter()
            .find(|route| {
                template::same_template(&route.panel, panel)
                    && same_document(&route.panel.surface, &panel.surface)
            })
            .cloned()
    }
}

impl PreparedRoute {
    /// Initializes a route without resolving its static document on the frame.
    pub(super) fn screen(&self) -> CachedScreen {
        let mut screen = CachedScreen::from_resolved(
            SCREEN,
            Arc::clone(&self.catalog),
            Context::default(),
            Arc::clone(&self.tree),
        );
        for name in self.panel.surface.collections.keys() {
            screen.virtualize_clipped_grid(name, ui::mod_panel::SurfaceCollection::INITIAL_WINDOW);
        }
        screen
    }
}

/// Scalar changes never invalidate a prepared static route.
fn same_document(a: &Surface, b: &Surface) -> bool {
    a.same_definition(b)
}
