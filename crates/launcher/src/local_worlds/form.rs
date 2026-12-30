use super::{
    options::{WorldOption, WorldOptions},
    world::{Difficulty, Generator, NewWorld, World, WorldUpdate},
};
use bridge::{Backend, GameMode};

/// Vanilla's world name field limit (`CreateNewWorld.general`, 30 characters); the core allows 64.
pub const MAX_WORLD_NAME_CHARS: usize = 30;
/// Vanilla's seed field limit.
pub const MAX_SEED_CHARS: usize = 32;
const DEFAULT_WORLD_NAME: &str = "My World";

/// Servers offered when creating a world, in display order.
#[cfg(not(target_os = "android"))]
pub const CREATE_BACKENDS: [Backend; 2] = [Backend::Bds, Backend::Unastar];
#[cfg(target_os = "android")]
pub const CREATE_BACKENDS: [Backend; 1] = [Backend::Bds];

/// Editable settings of the create-world screen.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreateForm {
    pub backend: Backend,
    pub name: String,
    pub game_mode: GameMode,
    pub generator: Generator,
    pub difficulty: Difficulty,
    /// Blank means random; digits are used as-is and other text uses a character hash.
    pub seed_text: String,
    pub options: WorldOptions,
}

impl Default for CreateForm {
    fn default() -> Self {
        Self {
            backend: Backend::default(),
            name: DEFAULT_WORLD_NAME.to_owned(),
            game_mode: GameMode::Survival,
            generator: Generator::Normal,
            difficulty: Difficulty::Normal,
            seed_text: String::new(),
            options: Default::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormError {
    EmptyName,
    NameTooLong,
    ControlCharacters,
    SeedTooLong,
}

impl FormError {
    pub fn message(self) -> &'static str {
        match self {
            Self::EmptyName => "Enter a world name",
            Self::NameTooLong => "World name is too long",
            Self::ControlCharacters => "World name has invalid characters",
            Self::SeedTooLong => "World seed is too long",
        }
    }
}

/// Trims and validates a world name against the core's limits.
pub fn validate_name(name: &str) -> Result<String, FormError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(FormError::EmptyName);
    }
    if name.chars().count() > MAX_WORLD_NAME_CHARS {
        return Err(FormError::NameTooLong);
    }
    if name.chars().any(char::is_control) {
        return Err(FormError::ControlCharacters);
    }
    Ok(name.to_owned())
}

/// Numeric text is the seed; other text uses a signed 32-bit character hash; blank is random.
pub fn seed_from_text(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(seed) = text.parse::<i64>() {
        return Some(seed);
    }
    let hash = text.chars().fold(0i32, |hash, ch| {
        hash.wrapping_mul(31).wrapping_add(ch as i32)
    });
    Some(i64::from(hash))
}

/// Editable settings of a saved world.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EditForm {
    pub id: String,
    pub name: String,
    pub game_mode: GameMode,
    pub difficulty: Difficulty,
    pub options: WorldOptions,
    /// The values shown when this form opened, used to isolate user edits.
    pub(super) original_options: WorldOptions,
}

impl EditForm {
    pub fn of(world: &World) -> Self {
        Self {
            id: world.id.clone(),
            name: world.name.clone(),
            game_mode: world.game_mode,
            difficulty: world.difficulty,
            options: world.options.edit_draft(),
            original_options: world.options.clone(),
        }
    }

    /// Includes only fields that differ from the `saved` world, using the validated `name`.
    pub fn changes_from(&self, saved: &World, name: String) -> WorldUpdate {
        WorldUpdate {
            name: (name != saved.name).then_some(name),
            game_mode: (self.game_mode != saved.game_mode).then_some(self.game_mode),
            difficulty: (self.difficulty != saved.difficulty).then_some(self.difficulty),
            options: {
                let changes = self.options.changes_from(&self.original_options);
                (!changes.is_empty()).then_some(changes)
            },
        }
    }
}

impl CreateForm {
    pub fn build(&self) -> Result<NewWorld, FormError> {
        if self.seed_text.chars().count() > MAX_SEED_CHARS {
            return Err(FormError::SeedTooLong);
        }
        // The form keeps the other server's choices in case the player switches back.
        let mut options = self.options.clone();
        options.retain(|id| id.supported_by(self.backend));
        if self.backend == Backend::Unastar {
            // Rust BDS worlds are single-player, unlike the option's default.
            options.set(WorldOption::Multiplayer, 0);
        }
        Ok(NewWorld {
            name: validate_name(&self.name)?,
            game_mode: self.game_mode,
            generator: self.generator,
            difficulty: self.difficulty,
            backend: Some(self.backend),
            seed: seed_from_text(&self.seed_text),
            options,
            packs: Vec::new(),
        })
    }
}

/// Label for natural terrain hosted by BDS.
pub const NORMAL_WORLD_LABEL: &str = "Infinite";
pub const FLAT_WORLD_LABEL: &str = "Flat";

pub fn backend_label(backend: Backend) -> &'static str {
    match backend {
        Backend::LegacyDragonfly => "Conversion required",
        Backend::Bds => "BDS",
        Backend::Unastar => "Rust BDS (Experimental)",
    }
}

pub fn world_type_label(generator: Generator) -> &'static str {
    match generator {
        Generator::Normal => NORMAL_WORLD_LABEL,
        Generator::Flat => FLAT_WORLD_LABEL,
    }
}

pub fn game_mode_label(mode: GameMode) -> &'static str {
    match mode {
        GameMode::Survival => "Survival",
        GameMode::Creative => "Creative",
        GameMode::Adventure => "Adventure",
    }
}

/// Vanilla's per-mode description under the game mode control.
pub fn game_mode_description(mode: GameMode) -> &'static str {
    match mode {
        GameMode::Survival => {
            "Explore a mysterious world where you build, collect, craft, and fight monsters."
        }
        GameMode::Creative => {
            "Create, build, and explore without limits. You can fly, have endless materials, and \
             can't be hurt by monsters."
        }
        GameMode::Adventure => {
            "You get to set your own rules through in-game commands on how you and other can \
             interact with the game."
        }
    }
}

/// Vanilla's per-difficulty description under the difficulty control.
pub fn difficulty_description(difficulty: Difficulty) -> &'static str {
    match difficulty {
        Difficulty::Peaceful => {
            "No hostile mobs and only some neutral mobs spawn. Hunger bar doesn't deplete and \
             health replenishes over time."
        }
        Difficulty::Easy => {
            "Hostile mobs spawn but deal less damage. Hunger bar depletes and drains health down \
             to 5 hearts."
        }
        Difficulty::Normal => {
            "Hostile mobs spawn and deal standard damage. Hunger bar depletes and drains health \
             down to half a heart."
        }
        Difficulty::Hard => {
            "Hostile mobs spawn and deal more damage. Hunger bar depletes and drains all health."
        }
    }
}

pub fn difficulty_label(difficulty: Difficulty) -> &'static str {
    match difficulty {
        Difficulty::Peaceful => "Peaceful",
        Difficulty::Easy => "Easy",
        Difficulty::Normal => "Normal",
        Difficulty::Hard => "Hard",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_build_a_random_seed_survival_world() {
        let form = CreateForm::default();
        assert_eq!(form.backend, Backend::Bds);
        let world = form.build().expect("valid defaults");
        assert_eq!(world.name, "My World");
        assert_eq!(world.game_mode, GameMode::Survival);
        assert_eq!(world.seed, None);
        assert_eq!(world.backend, Some(Backend::Bds));
        let flat = CreateForm {
            generator: Generator::Flat,
            ..CreateForm::default()
        };
        assert_eq!(flat.build().map(|w| w.backend), Ok(Some(Backend::Bds)));
    }

    #[test]
    fn each_server_gets_only_the_options_it_has() {
        let mut form = CreateForm::default();
        for id in [
            WorldOption::ActivateCheats,
            WorldOption::BonusChest,
            WorldOption::GenerationThreads,
        ] {
            form.options.set(id, 1);
        }
        let mut build = |backend| {
            form.backend = backend;
            form.build().unwrap().options
        };
        let rust = build(Backend::Unastar);
        assert!(rust.enabled(WorldOption::ActivateCheats));
        assert!(rust.enabled(WorldOption::GenerationThreads));
        assert!(!rust.enabled(WorldOption::BonusChest));
        assert!(!rust.enabled(WorldOption::Multiplayer));
        let bds = build(Backend::Bds);
        assert!(bds.enabled(WorldOption::ActivateCheats));
        assert!(bds.enabled(WorldOption::BonusChest));
        assert!(bds.enabled(WorldOption::Multiplayer));
        assert!(!bds.enabled(WorldOption::GenerationThreads));
    }

    #[test]
    fn world_seed_limits_count_characters_and_preserve_unicode_hashing() {
        let mut form = CreateForm {
            seed_text: "\u{1f642}".repeat(MAX_SEED_CHARS),
            ..Default::default()
        };
        assert!(form.build().is_ok());
        form.seed_text.push('x');
        assert_eq!(form.build(), Err(FormError::SeedTooLong));
    }

    #[test]
    fn name_is_trimmed_and_validated() {
        assert_eq!(validate_name("  Home  "), Ok("Home".to_owned()));
        assert_eq!(validate_name("   "), Err(FormError::EmptyName));
        assert_eq!(validate_name(&"x".repeat(31)), Err(FormError::NameTooLong));
        assert_eq!(validate_name(&"x".repeat(30)).map(|n| n.len()), Ok(30));
        assert_eq!(validate_name("a\nb"), Err(FormError::ControlCharacters));
    }

    #[test]
    fn seed_text_numeric_zero_negative_blank_and_hashed() {
        assert_eq!(seed_from_text(""), None);
        assert_eq!(seed_from_text("  "), None);
        assert_eq!(seed_from_text("0"), Some(0));
        assert_eq!(seed_from_text(" -42 "), Some(-42));
        let hashed = seed_from_text("glacier");
        assert!(hashed.is_some());
        assert_eq!(hashed, seed_from_text("glacier"));
        assert_ne!(hashed, seed_from_text("glacier2"));
        assert_eq!(seed_from_text("abc"), Some(96354));
        assert_eq!(seed_from_text("\u{1f642}"), Some(0x1f642));
    }
}
