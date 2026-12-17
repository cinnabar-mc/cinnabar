//! The carrier table: every compiled carrier with its `assetc` recipe, inputs and outputs. `assetc
//! prepare`, first-run setup, `dist-local` and the startup filename constants all read it.

pub mod startup;

use std::path::{Path, PathBuf};

/// Output directory below a checkout.
pub const COMPILED_DIR: &str = ".local/assets/compiled";
/// Per-carrier fingerprints, written beside the carriers they describe.
pub const STAMP_FILE: &str = "prepared.json";

pub const VANILLA_MANIFEST: &str = "assets/vanilla-source.json";
pub const FONT_MANIFEST: &str = "assets/cinnangles-sans-source.json";
pub const FONT_TEN_MANIFEST: &str = "assets/cinnangles-ten-source.json";
pub const FONT_SEVEN_MANIFEST: &str = "assets/cinnangles-seven-source.json";
pub const FONT_FIVE_MANIFEST: &str = "assets/cinnangles-five-source.json";
pub const FONT_FIVE_BOLD_MANIFEST: &str = "assets/cinnangles-five-bold-source.json";
pub const FONT_SMOOTH_MANIFEST: &str = "assets/noto-sans-source.json";
pub const OREUI_ICONS_MANIFEST: &str = "assets/oreui-icons-source.json";

mod fonts;
pub use fonts::{AsciiBearing, FontFace};
const HUD_MANIFEST: &str = "assets/hud-source-v2259.json";
const BLOCK_REGISTRY: &str = "crates/assets/data/block-registry-v2259.bin";
const LIGHT_REGISTRY: &str = "crates/assets/data/block-light-registry-v2259.bin";
const BIOME_REGISTRY: &str = "crates/assets/data/biome-registry-v2259.bin";

/// The physics carrier filename shared by packaged and development installs.
#[must_use]
pub fn physics_registry_basename() -> &'static str {
    Path::new(crate::pinned_content::physics_registry_source())
        .file_name()
        .and_then(|name| name.to_str())
        .expect("target manifest physics registry has a UTF-8 filename")
}

/// The compiler entry point that builds a carrier.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Recipe {
    World,
    BlockPhysics,
    ItemFacts,
    Atmosphere,
    Entity,
    EntityFacts,
    Font,
    Hud,
    Lang,
    Languages,
    Icon,
    Audio,
    Actor,
    AudioBank,
    Equipment,
    Ui,
    Particle,
    BlockEntity,
    Weather,
    HudExtras,
    StarterSkins,
    AudioPcm,
    OreUiIcons,
}

/// What a recipe reads besides the compiler itself; tracked paths are checkout-relative.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Input {
    /// The pinned sample `resource_pack`, identified by [`VANILLA_MANIFEST`].
    Pack,
    /// The pinned behavior-pack source used by authored entity and item facts.
    BehaviorPack,
    /// The source manifest the compiler embeds.
    Manifest(&'static str),
    File(&'static str),
    /// The font file the given font manifest names, below `assets/fonts/`.
    FontFile(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Carrier {
    /// Stable key for `--only`, the stamp and `make <name>-assets`.
    pub name: &'static str,
    pub label: &'static str,
    pub recipe: Recipe,
    /// Optional semantic outline face and its pinned source metrics.
    pub font_face: Option<FontFace>,
    /// File, or directory, below the output directory.
    pub output: &'static str,
    pub report: Option<&'static str>,
    /// Packaged startup needs it, so a failed build aborts preparation.
    pub required: bool,
    /// Built for packaged installs; development-only carriers are not.
    pub installed: bool,
    pub inputs: &'static [Input],
    /// Carriers whose outputs this recipe reads.
    pub reads: &'static [&'static str],
}

const PACK: &[Input] = &[Input::Pack, Input::Manifest(VANILLA_MANIFEST)];

const fn carrier(
    name: &'static str,
    label: &'static str,
    recipe: Recipe,
    output: &'static str,
    report: Option<&'static str>,
    required: bool,
) -> Carrier {
    Carrier {
        name,
        label,
        recipe,
        font_face: None,
        output,
        report,
        required,
        installed: true,
        inputs: PACK,
        reads: &[],
    }
}

pub const WORLD: Carrier = Carrier {
    inputs: &[
        Input::Pack,
        Input::Manifest(VANILLA_MANIFEST),
        Input::File(BLOCK_REGISTRY),
        Input::File(LIGHT_REGISTRY),
        Input::File(BIOME_REGISTRY),
    ],
    ..carrier(
        "world",
        "Compiling world assets",
        Recipe::World,
        "vanilla-v2259.mcbea",
        None,
        true,
    )
};
/// Pinned gameplay item facts, independent of fetched artwork.
pub const ITEM_FACTS: Carrier = Carrier {
    inputs: &item_facts_inputs(),
    ..carrier(
        "item-facts",
        "Compiling item facts",
        Recipe::ItemFacts,
        crate::facts::ITEM_FACTS_FILENAME,
        None,
        true,
    )
};

/// Converts the shared compiler source list into tracked recipe inputs.
const fn item_facts_inputs() -> [Input; crate::facts::ITEM_FACTS_INPUTS.len()] {
    let mut inputs = [Input::File(""); crate::facts::ITEM_FACTS_INPUTS.len()];
    let mut index = 0;
    while index < inputs.len() {
        inputs[index] = Input::File(crate::facts::ITEM_FACTS_INPUTS[index]);
        index += 1;
    }
    inputs
}

pub const BLOCK_PHYSICS: Carrier = Carrier {
    inputs: &[
        Input::File(BLOCK_REGISTRY),
        Input::File("crates/assets/data/block-physics-seed-v2259.bin"),
    ],
    ..carrier(
        "physics",
        "Compiling block geometry",
        Recipe::BlockPhysics,
        "block-physics-v2259.bin",
        None,
        true,
    )
};
pub const ATMOSPHERE: Carrier = carrier(
    "atmosphere",
    "Compiling sky assets",
    Recipe::Atmosphere,
    "vanilla-v1.mcbeatm",
    Some("atmosphere-assets.json"),
    true,
);
pub const ENTITY_FACTS: Carrier = Carrier {
    inputs: &[Input::File(crate::facts::entity::SOURCE_PATH)],
    ..carrier(
        "entity-facts",
        "Installing entity facts",
        Recipe::EntityFacts,
        crate::facts::entity::FILENAME,
        None,
        true,
    )
};
pub const ENTITY: Carrier = Carrier {
    inputs: &[
        Input::File(crate::facts::entity::SOURCE_PATH),
        Input::Pack,
        Input::Manifest(VANILLA_MANIFEST),
        Input::File(crate::item::grip::GRIP_INPUT_PATH),
        Input::File(crate::item::glint::INPUT_PATH),
        Input::File(crate::item::fuel::INPUT_PATH),
        Input::File(crate::item::retail::INPUT_PATH),
        Input::BehaviorPack,
    ],
    ..carrier(
        "entity",
        "Compiling entity assets",
        Recipe::Entity,
        "vanilla-v1.mcbeent",
        Some("entity-assets.json"),
        true,
    )
};
pub const FONT: Carrier = Carrier {
    font_face: Some(FontFace {
        native_raster: false,
        name: "Cinnangles Sans",
        json_ui_alias: None,
        ascii_bearing: None,
        space_em_1000: None,
        manifest: include_bytes!("../../../assets/cinnangles-sans-source.json"),
        units_per_em: 1152,
        raster_em: 18,
        ascent: 896,
        descent: 128,
    }),
    inputs: &[
        Input::Manifest(FONT_MANIFEST),
        Input::FontFile(FONT_MANIFEST),
    ],
    ..carrier(
        "font",
        "Compiling Cinnangles Sans",
        Recipe::Font,
        "ui-cinnangles-sans-v1.mcbefont",
        Some("ui-cinnangles-sans-font-assets.json"),
        false,
    )
};
pub const FONT_TEN: Carrier = Carrier {
    font_face: Some(FontFace {
        native_raster: true,
        name: "Cinnangles Ten",
        json_ui_alias: Some("MinecraftTen"),
        ascii_bearing: None,
        space_em_1000: None,
        manifest: include_bytes!("../../../assets/cinnangles-ten-source.json"),
        units_per_em: 1000,
        raster_em: 20,
        ascent: 990,
        descent: 250,
    }),
    inputs: &[
        Input::Manifest(FONT_TEN_MANIFEST),
        Input::FontFile(FONT_TEN_MANIFEST),
    ],
    ..carrier(
        "font-ten",
        "Compiling Cinnangles Ten",
        Recipe::Font,
        "ui-cinnangles-ten-v3.mcbeface",
        Some("ui-cinnangles-ten-font-assets.json"),
        false,
    )
};
pub const FONT_SEVEN: Carrier = Carrier {
    font_face: Some(FontFace {
        native_raster: true,
        name: "Cinnangles Seven",
        json_ui_alias: None,
        ascii_bearing: None,
        space_em_1000: None,
        manifest: include_bytes!("../../../assets/cinnangles-seven-source.json"),
        units_per_em: 1000,
        raster_em: 20,
        ascent: 800,
        descent: 100,
    }),
    inputs: &[
        Input::Manifest(FONT_SEVEN_MANIFEST),
        Input::FontFile(FONT_SEVEN_MANIFEST),
    ],
    ..carrier(
        "font-seven",
        "Compiling Cinnangles Seven",
        Recipe::Font,
        "ui-cinnangles-seven-v3.mcbeface",
        Some("ui-cinnangles-seven-font-assets.json"),
        false,
    )
};
pub const FONT_FIVE: Carrier = Carrier {
    font_face: Some(FontFace {
        native_raster: true,
        name: "Cinnangles Five",
        json_ui_alias: None,
        ascii_bearing: None,
        space_em_1000: None,
        manifest: include_bytes!("../../../assets/cinnangles-five-source.json"),
        units_per_em: 1000,
        raster_em: 20,
        ascent: 1120,
        descent: 280,
    }),
    inputs: &[
        Input::Manifest(FONT_FIVE_MANIFEST),
        Input::FontFile(FONT_FIVE_MANIFEST),
    ],
    ..carrier(
        "font-five",
        "Compiling Cinnangles Five",
        Recipe::Font,
        "ui-cinnangles-five-v3.mcbeface",
        Some("ui-cinnangles-five-font-assets.json"),
        false,
    )
};
pub const FONT_FIVE_BOLD: Carrier = Carrier {
    font_face: Some(FontFace {
        native_raster: true,
        name: "Cinnangles Five Bold",
        json_ui_alias: None,
        ascii_bearing: None,
        space_em_1000: None,
        manifest: include_bytes!("../../../assets/cinnangles-five-bold-source.json"),
        units_per_em: 1000,
        raster_em: 20,
        ascent: 1138,
        descent: 306,
    }),
    inputs: &[
        Input::Manifest(FONT_FIVE_BOLD_MANIFEST),
        Input::FontFile(FONT_FIVE_BOLD_MANIFEST),
    ],
    ..carrier(
        "font-five-bold",
        "Compiling Cinnangles Five Bold",
        Recipe::Font,
        "ui-cinnangles-five-bold-v3.mcbeface",
        Some("ui-cinnangles-five-bold-font-assets.json"),
        false,
    )
};
/// The JSON-UI `smooth` face: Bedrock's smooth font is Noto Sans, so this
/// carrier serves that alias with the shipped OFL face under `assets/fonts`.
/// Its catalog name differs from the family so a pack font named `Noto Sans` keeps its own face.
pub const FONT_SMOOTH: Carrier = Carrier {
    font_face: Some(FontFace {
        native_raster: true,
        name: "Noto Sans (smooth)",
        json_ui_alias: Some("smooth"),
        ascii_bearing: None,
        space_em_1000: None,
        manifest: include_bytes!("../../../assets/noto-sans-source.json"),
        units_per_em: 1000,
        raster_em: 20,
        ascent: 1069,
        descent: 293,
    }),
    inputs: &[
        Input::Manifest(FONT_SMOOTH_MANIFEST),
        Input::FontFile(FONT_SMOOTH_MANIFEST),
    ],
    ..carrier(
        "font-smooth",
        "Compiling Noto Sans",
        Recipe::Font,
        "ui-noto-sans-v1.mcbeface",
        Some("ui-noto-sans-font-assets.json"),
        false,
    )
};
pub const HUD: Carrier = Carrier {
    inputs: &[Input::Pack, Input::Manifest(HUD_MANIFEST)],
    ..carrier(
        "hud",
        "Compiling HUD sprites",
        Recipe::Hud,
        "vanilla-v1.mcbehud",
        Some("hud-assets.json"),
        true,
    )
};
pub const LANG: Carrier = carrier(
    "lang",
    "Compiling language files",
    Recipe::Lang,
    "vanilla-v1.mcbelang",
    Some("lang-assets.json"),
    true,
);
pub const LANGUAGES: Carrier = carrier(
    "language",
    "Compiling other languages",
    Recipe::Languages,
    "lang",
    None,
    false,
);
pub const ICON: Carrier = Carrier {
    reads: &[WORLD.name],
    ..carrier(
        "icon",
        "Compiling item icons",
        Recipe::Icon,
        "vanilla-v1.mcbeico",
        Some("icon-assets.json"),
        true,
    )
};
pub const AUDIO: Carrier = carrier(
    "audio",
    "Compiling audio catalog",
    Recipe::Audio,
    "vanilla-v1.mcbeaud",
    Some("audio-assets.json"),
    false,
);
pub const ACTOR: Carrier = Carrier {
    inputs: &[
        Input::File(crate::facts::entity::SOURCE_PATH),
        Input::Pack,
        Input::Manifest(VANILLA_MANIFEST),
        Input::BehaviorPack,
    ],
    ..carrier(
        "actor",
        "Compiling actor assets",
        Recipe::Actor,
        "vanilla-v1.mcbeact",
        Some("actor-assets.json"),
        false,
    )
};
pub const AUDIO_BANK: Carrier = Carrier {
    inputs: &[Input::Pack],
    ..carrier(
        "audio-bank",
        "Compiling sound bank",
        Recipe::AudioBank,
        "vanilla-v1.mcbesnd",
        Some("audio-bank.json"),
        false,
    )
};
pub const EQUIPMENT: Carrier = Carrier {
    inputs: &[
        Input::File(crate::facts::entity::SOURCE_PATH),
        Input::Pack,
        Input::Manifest(VANILLA_MANIFEST),
        Input::BehaviorPack,
    ],
    ..carrier(
        "equipment",
        "Compiling equipment assets",
        Recipe::Equipment,
        "vanilla-v1.mcbeeqp",
        Some("equipment-assets.json"),
        false,
    )
};
pub const UI: Carrier = carrier(
    "ui",
    "Compiling UI textures",
    Recipe::Ui,
    "vanilla-v1.mcbeui",
    Some("ui-assets.json"),
    true,
);
pub const PARTICLE: Carrier = carrier(
    "particle",
    "Compiling particles",
    Recipe::Particle,
    "vanilla-v1.mcbept",
    Some("particle-assets.json"),
    false,
);
pub const BLOCK_ENTITY: Carrier = carrier(
    "block-entity",
    "Compiling block entities",
    Recipe::BlockEntity,
    "vanilla-v1.mcbeben",
    Some("block-entity-assets.json"),
    false,
);
pub const WEATHER: Carrier = Carrier {
    inputs: &[Input::Pack],
    ..carrier(
        "weather",
        "Compiling weather textures",
        Recipe::Weather,
        "vanilla-v1.mcbewth",
        None,
        false,
    )
};
pub const HUD_EXTRAS: Carrier = Carrier {
    inputs: &[Input::Pack],
    ..carrier(
        "hud-extras",
        "Compiling HUD extras",
        Recipe::HudExtras,
        "vanilla-v1.mcbehxt",
        None,
        false,
    )
};
pub const STARTER_SKINS: Carrier = Carrier {
    inputs: &[Input::Pack],
    ..carrier(
        "skins",
        "Compiling starter skins",
        Recipe::StarterSkins,
        "vanilla-v1.mcbeskn",
        None,
        false,
    )
};
/// Shipped original OreUI artwork; the manifest's per-file digests cover its PNG sources.
pub const OREUI_ICONS: Carrier = Carrier {
    inputs: &[Input::Manifest(OREUI_ICONS_MANIFEST)],
    ..carrier(
        "oreui-icons",
        "Compiling OreUI icons",
        Recipe::OreUiIcons,
        "ui-oreui-icons-v1.mcbeoui",
        None,
        false,
    )
};
/// Development-only finite predecode of one reviewed sample.
pub const AUDIO_PCM: Carrier = Carrier {
    installed: false,
    reads: &[AUDIO.name],
    ..carrier(
        "audio-pcm",
        "Compiling reviewed PCM sample",
        Recipe::AudioPcm,
        "vanilla-v1.mcbepcm",
        Some("audio-pcm-assets.json"),
        false,
    )
};

/// Every carrier, in the order progress reports them.
pub const CARRIERS: &[Carrier] = &[
    ITEM_FACTS,
    BLOCK_PHYSICS,
    WORLD,
    ATMOSPHERE,
    ENTITY,
    ENTITY_FACTS,
    FONT,
    FONT_TEN,
    FONT_SEVEN,
    FONT_FIVE,
    FONT_FIVE_BOLD,
    FONT_SMOOTH,
    OREUI_ICONS,
    HUD,
    LANG,
    LANGUAGES,
    ICON,
    AUDIO,
    ACTOR,
    AUDIO_BANK,
    EQUIPMENT,
    UI,
    PARTICLE,
    BLOCK_ENTITY,
    WEATHER,
    HUD_EXTRAS,
    STARTER_SKINS,
    AUDIO_PCM,
];

impl Carrier {
    /// The output and report paths below `dir`.
    pub fn outputs(&self, dir: &Path) -> impl Iterator<Item = PathBuf> {
        let dir = dir.to_path_buf();
        std::iter::once(self.output)
            .chain(self.report)
            .map(move |name| dir.join(name))
    }
}

#[must_use]
pub fn by_name(name: &str) -> Option<&'static Carrier> {
    CARRIERS.iter().find(|carrier| carrier.name == name)
}

/// Every carrier packaged startup needs.
pub fn required() -> impl Iterator<Item = &'static Carrier> {
    CARRIERS.iter().filter(|carrier| carrier.required)
}

/// Whether `dir` holds every required carrier.
#[must_use]
pub fn required_present(dir: &Path) -> bool {
    required().all(|carrier| dir.join(carrier.output).is_file())
}

/// Where tracked inputs resolve: a checkout, or an installer's preparation kit that mirrors the
/// checkout paths it ships.
#[derive(Clone, Debug)]
pub enum Sources {
    Checkout(PathBuf),
    Kit(PathBuf),
}

impl Sources {
    /// The file a checkout-relative, `/`-separated path names here, joined with native separators.
    #[must_use]
    pub fn resolve(&self, relative: &str) -> PathBuf {
        let (Self::Checkout(root) | Self::Kit(root)) = self;
        relative
            .split('/')
            .fold(root.clone(), |path, component| path.join(component))
    }
}

/// The bundled compiler inside a preparation kit.
#[must_use]
pub fn kit_compiler(kit: &Path) -> PathBuf {
    kit.join("bin").join(if cfg!(windows) {
        "assetc.exe"
    } else {
        "assetc"
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn physics_filename_follows_the_target_manifest() {
        let target: serde_json::Value =
            serde_json::from_str(include_str!("../../../assets/bedrock-target.json")).unwrap();
        let source = target["artifacts"]["physics_registry"].as_str().unwrap();
        assert_eq!(
            Path::new(physics_registry_basename()),
            Path::new(source).file_name().unwrap()
        );
    }

    #[test]
    fn names_and_outputs_are_unique() {
        let mut names = HashSet::new();
        let mut files = HashSet::new();
        for carrier in CARRIERS {
            assert!(names.insert(carrier.name), "{}", carrier.name);
            for file in std::iter::once(carrier.output).chain(carrier.report) {
                assert!(files.insert(file), "{file}");
            }
        }
    }

    #[test]
    fn a_carrier_reads_only_earlier_carriers_built_in_the_same_scope() {
        for carrier in CARRIERS {
            for &read in carrier.reads {
                let dependency = by_name(read).expect("every dependency names a carrier");
                let position = |name| CARRIERS.iter().position(|c| c.name == name);
                assert!(
                    position(read) < position(carrier.name),
                    "{} must follow {}, which it reads",
                    carrier.name,
                    dependency.name
                );
                assert!(
                    dependency.installed || !carrier.installed,
                    "installed {} reads development-only {}",
                    carrier.name,
                    dependency.name
                );
                assert!(
                    dependency.required || !carrier.required,
                    "required {} reads optional {}",
                    carrier.name,
                    dependency.name
                );
            }
        }
    }

    #[test]
    fn required_carriers_are_built_for_installs() {
        assert!(required().all(|carrier| carrier.installed));
    }

    #[test]
    fn shipped_fonts_are_optional_and_independent_of_the_game_pack() {
        for carrier in CARRIERS
            .iter()
            .filter(|carrier| carrier.recipe == Recipe::Font)
        {
            assert!(!carrier.required);
            assert!(carrier.installed);
            assert_eq!(carrier.recipe, Recipe::Font);
            assert!(!carrier.inputs.contains(&Input::Pack));
        }
    }

    #[test]
    fn shipped_oreui_icons_are_optional_and_independent_of_the_game_pack() {
        const { assert!(!OREUI_ICONS.required && OREUI_ICONS.installed) };
        assert_eq!(OREUI_ICONS.inputs, &[Input::Manifest(OREUI_ICONS_MANIFEST)]);
    }

    #[test]
    fn every_tracked_input_exists_in_the_checkout() {
        let root = Sources::Checkout(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
        for carrier in CARRIERS {
            for input in carrier.inputs {
                if let Input::Manifest(path) | Input::File(path) | Input::FontFile(path) = input {
                    assert!(root.resolve(path).is_file(), "{}: {path}", carrier.name);
                }
            }
        }
    }

    /// Every input, wherever it lives in the checkout, sits at the same path below the kit.
    #[test]
    fn kit_paths_mirror_the_checkout_with_native_separators() {
        let kit = Sources::Kit(PathBuf::from("kit"));
        let native = |parts: &[&str]| parts.iter().fold(PathBuf::from("kit"), |p, c| p.join(c));
        for (input, parts) in [
            (
                BLOCK_REGISTRY,
                &["crates", "assets", "data", "block-registry-v2259.bin"][..],
            ),
            (VANILLA_MANIFEST, &["assets", "vanilla-source.json"][..]),
            (
                crate::item::retail::INPUT_PATH,
                &["crates", "protocol", "data", "retail_items_1_26_70.tsv"][..],
            ),
        ] {
            // Byte equality: `Path` equality would accept mixed separators on Windows.
            assert_eq!(kit.resolve(input).as_os_str(), native(parts).as_os_str());
        }
    }

    #[test]
    fn required_present_needs_every_required_output() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!required_present(dir.path()));
        for carrier in required() {
            std::fs::write(dir.path().join(carrier.output), b"x").unwrap();
        }
        assert!(required_present(dir.path()));
        std::fs::remove_file(dir.path().join(WORLD.output)).unwrap();
        assert!(!required_present(dir.path()));
    }
}
