//! Panel helpers for tests in this crate and its callers.

use super::*;

impl ModUi {
    pub fn mod_panel_state(&self) -> Option<crate::test_support::ModPanelState<'_>> {
        let panel = self.mod_panel.as_ref()?;
        let screen = panel
            .prepared
            .as_ref()
            .filter(|_| panel.edit.is_none())
            .and_then(|route| {
                self.prepared_panel_ui
                    .get(&panel.owner)?
                    .cached_screen(route)
            })
            .unwrap_or(&panel.screen);
        Some(crate::test_support::ModPanelState {
            catalog: panel.catalog.as_ref(),
            frame: panel.frame.as_ref(),
            passes: screen.passes,
            #[cfg(feature = "test-support")]
            resolves: screen.resolves,
        })
    }

    /// Ink fits the panel's embedded HUD controls have computed.
    #[cfg(test)]
    pub(crate) fn mod_panel_embed_fits(&self) -> usize {
        self.mod_panel
            .as_ref()
            .map_or(0, |panel| panel.embeds.fit_computations())
    }
}
