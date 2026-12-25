//! Host handoff for selected language assets.
use crate::menu::MenuRuntime;
use client_ui::ui_runtime::UiRuntime;
use std::{path::PathBuf, sync::Arc};

impl MenuRuntime {
    /// Uses the selected carrier path and gives a CLI locale priority over the saved choice.
    pub fn with_language_assets(mut self, path: PathBuf, requested: Option<&str>) -> Self {
        self.preferences.language_asset_path = path;
        let code = assets::carriers::startup::active_language(
            requested.or(self.preferences.settings_options.language()),
        );
        Arc::make_mut(&mut self.preferences.settings_options).set_language(&code);
        self.preferences.language_pending = true;
        self
    }

    /// Changes the language selected by the vanilla radio collection.
    pub(in crate::menu) fn set_language(&mut self, index: u16) {
        let Some((code, _)) = self.preferences.language_choices.get(usize::from(index)) else {
            return;
        };
        if Arc::make_mut(&mut self.preferences.settings_options).set_language(code) {
            self.preferences.settings_dirty = true;
            self.preferences.language_pending = true;
        }
    }

    /// Whether a language change waits for [`Self::sync_language`].
    pub const fn language_pending(&self) -> bool {
        self.preferences.language_pending
    }

    /// Installs a selected carrier once; missing optional translations fall back to English.
    pub fn sync_language(&mut self, runtime: &mut UiRuntime) {
        if !self.preferences.language_pending {
            return;
        }
        self.preferences.language_pending = false;
        let language = assets::carriers::startup::active_language(
            self.preferences.settings_options.language(),
        );
        pack_runtime::pack_language::set_active_language(&language);
        let catalog = assets::carriers::startup::load_optional_language(
            &self.preferences.language_asset_path,
            &language,
            assets::carriers::startup::vanilla_source_manifest_json(),
        );
        runtime.set_active_language(catalog);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selecting_a_language_updates_runtime_text_and_english_restores_the_base() {
        let directory =
            std::env::temp_dir().join(format!("cinnabar-language-{}", std::process::id()));
        std::fs::create_dir_all(directory.join("lang")).unwrap();
        let provenance = assets::carriers::startup::canonical_source_manifest_sha256(
            assets::carriers::startup::vanilla_source_manifest_json(),
        );
        let entries = [assets::LangEntry {
            key: "tile.stone.name".into(),
            value: "Stein".into(),
        }];
        let bytes = assets::encode_lang_catalog(provenance, [0; 32], &entries).unwrap();
        std::fs::write(directory.join("lang/de_DE.mcbelang"), bytes).unwrap();
        let mut menu = MenuRuntime::new(true, 2, "Steve".into())
            .with_language_assets(directory.join("world.mcbea"), Some("en_US"));
        menu.preferences.language_choices = Arc::from([
            ("en_US".to_owned(), "English".to_owned()),
            ("de_DE".to_owned(), "Deutsch".to_owned()),
        ]);
        let entries = [assets::LangEntry {
            key: "tile.stone.name".into(),
            value: "Stone".into(),
        }];
        let bytes = assets::encode_lang_catalog(provenance, [0; 32], &entries).unwrap();
        let mut runtime = UiRuntime::new(0);
        runtime.set_lang_catalog(Arc::new(
            assets::RuntimeLangCatalog::decode(&bytes).unwrap(),
        ));
        menu.set_language(1);
        menu.sync_language(&mut runtime);
        assert_eq!(runtime.localized_item_name("minecraft:stone"), "Stein");
        menu.set_language(0);
        menu.sync_language(&mut runtime);
        assert_eq!(runtime.localized_item_name("minecraft:stone"), "Stone");
        std::fs::remove_dir_all(directory).unwrap();
    }
}
