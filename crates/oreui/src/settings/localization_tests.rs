//! French settings text stays readable through the production label resolver.

use super::{Content, localization};
use crate::review_tests::paint;
use launcher::menu::MenuView;
use launcher::menu::settings_options::SettingId;
use std::{collections::HashMap, sync::Arc};

#[test]
fn french_option_descriptions_precede_english_catalog_fallbacks() {
    let translate = |key: &str| match key {
        "options.borderlessFullscreen.description" => {
            Some(Arc::<str>::from("English borderless fullscreen help"))
        }
        _ => None,
    };
    for locale in ["fr_FR", "fr_CA", "en_US"] {
        let mut view = MenuView::new(true, "Player".into());
        assert!(Arc::make_mut(&mut view.settings_options).set_language(locale));
        paint(HashMap::new(), |canvas| {
            let content = Content {
                canvas,
                view: &view,
                span: [0.0, 1000.0],
                column_width: 1000.0,
                y: 0.0,
                translate: &translate,
                nested: false,
            };
            let (title, description) = content.option_text(SettingId::BorderlessFullscreen);
            let expected = if locale.starts_with("fr") {
                (
                    "Plein écran sans bordure",
                    "Restez sur le bureau actuel la prochaine fois que vous passez en plein écran.",
                )
            } else {
                (
                    "Borderless Fullscreen",
                    "English borderless fullscreen help",
                )
            };
            assert_eq!((title.as_str(), description.as_str()), expected, "{locale}");
        });
    }
}

#[test]
fn french_settings_text_preserves_accents_and_punctuation() {
    let cases = [
        ("options.framerateLimit.max", "Illimité"),
        ("options.fullscreen", "Plein écran"),
        ("Java 1.7", "Java 1.7"),
        ("Bedrock 1.12", "Bedrock 1.12"),
        ("Latest Bedrock", "Dernière version de Bedrock"),
        ("options.cinnabar.advanced", "Avancé"),
        ("menu.accessibility.tab.tts.title", "Synthèse vocale"),
        (
            "chat.settings.muteEmotes.description",
            "Préférence enregistrée ; le filtrage des émotes n'est pas encore disponible",
        ),
        (
            "chat.settings.tts.description",
            "Préférence enregistrée ; la lecture vocale du chat n'est pas encore disponible",
        ),
        (
            "options.cinnabar.worldsFolder.description",
            "Emplacement où vos mondes sont enregistrés",
        ),
        (
            "options.cinnabar.shaderPacksFolder.description",
            "Ajoutez des shaders Java ici ou glissez-déposez-les sur cette fenêtre",
        ),
        (
            "options.cinnabar.shaderOptions.buttonLabel",
            "Options du shader…",
        ),
        (
            "menu.keyboardAndMouse.tab.mappings.description",
            "Réattribuez toutes les touches clavier & souris pour jouer à votre façon",
        ),
        (
            "options.oreuiDarkMode.description",
            "Utiliser des surfaces sombres pour les menus, paramètres et boîtes de dialogue.",
        ),
    ];
    for locale in ["fr_FR", "fr_CA"] {
        let mut view = MenuView::new(true, "Player".into());
        assert!(Arc::make_mut(&mut view.settings_options).set_language(locale));
        paint(HashMap::new(), |canvas| {
            let content = Content {
                canvas,
                view: &view,
                span: [0.0, 1000.0],
                column_width: 1000.0,
                y: 0.0,
                translate: &|_| None,
                nested: false,
            };
            for (key, expected) in cases {
                assert_eq!(content.word(key), expected, "{locale}: {key}");
            }
        });
    }
}

#[test]
fn settings_text_preserves_catalog_and_fallback_resolution() {
    let translate = |key: &str| match key {
        "options.fullscreen" => Some(Arc::<str>::from("Vollbild")),
        "catalog.only" => Some(Arc::<str>::from("Texte du catalogue")),
        _ => None,
    };
    for language in [None, Some("en_US"), Some("de_DE")] {
        assert_eq!(
            localization::word("options.fullscreen", language, &translate),
            "Vollbild"
        );
    }
    for language in [Some("fr_FR"), Some("fr_CA")] {
        assert_eq!(
            localization::word("options.fullscreen", language, &translate),
            "Plein écran"
        );
        assert_eq!(
            localization::word("catalog.only", language, &translate),
            "Texte du catalogue"
        );
        assert_eq!(
            localization::word("options.on", language, &translate),
            "Oui"
        );
        assert_eq!(
            localization::word("options.off", language, &translate),
            "Non"
        );
        assert_eq!(
            localization::word("chat.settings.muteAll", language, &translate),
            "Masquer le chat"
        );
        assert_eq!(
            localization::word("options.renderDistanceFormat", language, &translate),
            "%s tronçons"
        );
        assert_eq!(
            localization::word("unknown.setting", language, &translate),
            "unknown.setting"
        );
        assert_eq!(localization::word("", language, &translate), "");
    }
}

/// Missing catalog entries use the current mention target labels and help text.
#[test]
fn mention_target_fallbacks_use_current_chat_labels() {
    for (key, expected) in [
        ("chat.settings.mentionsTarget", "Highlight Mentions"),
        (
            "chat.settings.mentionsTarget.description",
            "Choose which player mentions to highlight",
        ),
        ("chat.settings.mentionsTarget.everyone", "Everyone"),
        ("chat.settings.mentionsTarget.self", "Only Me"),
    ] {
        assert_eq!(
            localization::word(key, Some("en_US"), &|_| None),
            expected,
            "{key}"
        );
    }
}

/// The chat width row uses the stock catalog title and built-in French help.
#[test]
fn chat_width_row_localizes_title_and_help() {
    let locales = ["en_US", "fr_FR", "fr_CA", "de_DE"];
    let resolved = locales.map(|locale| {
        let mut view = MenuView::new(true, "Player".into());
        assert!(Arc::make_mut(&mut view.settings_options).set_language(locale));
        let translate = |key: &str| match (locale, key) {
            ("de_DE", "options.chat.width") => Some("Breite".into()),
            ("fr_FR" | "fr_CA", "options.chat.width") => Some("Width".into()),
            _ => None,
        };
        let mut text = (String::new(), String::new());
        paint(HashMap::new(), |canvas| {
            let content = Content {
                canvas,
                view: &view,
                span: [0.0, 1000.0],
                column_width: 1000.0,
                y: 0.0,
                translate: &translate,
                nested: false,
            };
            text = content.option_text(SettingId::ChatMessageMaxWidth);
        });
        text
    });
    let english_help = "Adjust the maximum width of chat messages";
    let french_help = "Ajuster la largeur maximale des messages du chat";
    assert_eq!(
        resolved
            .each_ref()
            .map(|(title, help)| (title.as_str(), help.as_str())),
        [
            ("Width", english_help),
            ("Largeur", french_help),
            ("Largeur", french_help),
            ("Breite", english_help),
        ],
        "locales in order: {locales:?}"
    );
}

/// The wheel toggle has built-in English and French text without a resource-pack catalog.
#[test]
fn wheel_hotbar_labels_use_builtin_english_and_french() {
    let title = "mouse_wheel_hotbar_scrolling";
    let help = "mouse_wheel_hotbar_scrolling.description";
    for (locale, expected_title, expected_help) in [
        (
            "en_US",
            "Mouse wheel hotbar scrolling",
            "Cycle hotbar slots with the mouse wheel. Turn off to ignore wheel input in gameplay.",
        ),
        (
            "fr_FR",
            "Défilement de la barre d'outils avec la molette",
            "Alterne les emplacements de la barre d'outils avec la molette. Désactivez cette option pour ignorer la molette pendant le jeu.",
        ),
        (
            "fr_CA",
            "Défilement de la barre d'outils avec la molette",
            "Alterne les emplacements de la barre d'outils avec la molette. Désactivez cette option pour ignorer la molette pendant le jeu.",
        ),
    ] {
        assert_eq!(
            localization::word(title, Some(locale), &|_| None),
            expected_title,
            "{locale}"
        );
        assert_eq!(
            localization::word(help, Some(locale), &|_| None),
            expected_help,
            "{locale}"
        );
    }
}

/// Locales without built-in text read the toggle's title and help from the active catalog.
#[test]
fn wheel_hotbar_row_uses_catalog_text_where_no_builtin_locale_exists() {
    let translate = |key: &str| match key {
        "mouse_wheel_hotbar_scrolling" => Some(Arc::<str>::from("Katalog Mausrad")),
        "mouse_wheel_hotbar_scrolling.description" => Some(Arc::<str>::from("Katalog Hilfe")),
        _ => None,
    };
    for (locale, expected_title, expected_help) in [
        ("de_DE", "Katalog Mausrad", "Katalog Hilfe"),
        (
            "fr_FR",
            "Défilement de la barre d'outils avec la molette",
            "Alterne les emplacements de la barre d'outils avec la molette. Désactivez cette option pour ignorer la molette pendant le jeu.",
        ),
    ] {
        let mut view = MenuView::new(true, "Player".into());
        assert!(Arc::make_mut(&mut view.settings_options).set_language(locale));
        paint(HashMap::new(), |canvas| {
            let content = Content {
                canvas,
                view: &view,
                span: [0.0, 1000.0],
                column_width: 1000.0,
                y: 0.0,
                translate: &translate,
                nested: false,
            };
            assert_eq!(
                content.option_text(SettingId::MouseWheelHotbarScrolling),
                (expected_title.to_owned(), expected_help.to_owned()),
                "{locale}"
            );
        });
    }
}

/// Cloud rows display localized titles, help and distance values without a catalog.
#[test]
fn cloud_distance_labels_use_the_selected_language() {
    for (locale, title, help, value) in [
        (
            "fr_FR",
            "Distance des nuages",
            "Ajustez la distance d'affichage des nuages jusqu'à 128 tronçons avec fondu dans le brouillard.",
            "64 tronçons",
        ),
        (
            "fr_CA",
            "Distance des nuages",
            "Ajustez la distance d'affichage des nuages jusqu'à 128 tronçons avec fondu dans le brouillard.",
            "64 tronçons",
        ),
        (
            "en_US",
            "Cloud Distance",
            "Adjust how far clouds render in chunks (up to 128 chunks) with smooth distance fog fade.",
            "64 chunks",
        ),
    ] {
        let mut view = MenuView::new(true, "Player".into());
        assert!(Arc::make_mut(&mut view.settings_options).set_language(locale));
        Arc::make_mut(&mut view.settings_options).set(SettingId::CloudDistance.index(), 64);
        let (_, _, nodes) = paint(HashMap::new(), |canvas| {
            let mut content = Content {
                canvas,
                view: &view,
                span: [0.0, 1000.0],
                column_width: 1000.0,
                y: 0.0,
                translate: &|_| None,
                nested: false,
            };
            let (label, description) = content.option_text(SettingId::CloudDistance);
            assert_eq!(label, title, "{locale}");
            assert_eq!(description, help, "{locale}");
            content.option(SettingId::CloudDistance).unwrap();
        });
        let text: String = nodes
            .iter()
            .filter_map(|node| match node.visual() {
                ui::UiVisual::Text { layout, .. } => Some(
                    layout
                        .glyphs()
                        .iter()
                        .map(|glyph| glyph.codepoint)
                        .collect::<String>(),
                ),
                _ => None,
            })
            .collect::<String>()
            .replace(' ', "");
        assert!(text.contains(&value.replace(' ', "")), "{locale}: {text}");
    }
}
