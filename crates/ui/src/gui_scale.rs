use crate::geometry::gui_scale;

/// Player-selected percentage of the optimal desktop GUI scale.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GuiScalePercent(u8);

impl GuiScalePercent {
    pub const MIN: u8 = 1;
    pub const DEFAULT: Self = Self(100);
    pub const MAX: u8 = 200;

    /// Validates an explicit percentage.
    pub const fn new(value: u8) -> Option<Self> {
        if value >= Self::MIN && value <= Self::MAX {
            Some(Self(value))
        } else {
            None
        }
    }

    /// Bounds a computed percentage to the supported range.
    pub fn clamped(value: u8) -> Self {
        Self(value.clamp(Self::MIN, Self::MAX))
    }

    pub const fn get(self) -> u8 {
        self.0
    }

    /// Normalized slider position for this percentage.
    pub fn fraction(self) -> f32 {
        f32::from(self.0 - Self::MIN) / f32::from(Self::MAX - Self::MIN)
    }

    /// Quantizes a normalized slider position to the nearest percentage.
    pub fn from_fraction(fraction: f32) -> Self {
        Self::clamped(
            Self::MIN + (fraction.clamp(0.0, 1.0) * f32::from(Self::MAX - Self::MIN)).round() as u8,
        )
    }

    /// Moves by percentage points and stops at either end.
    pub fn step(self, delta: i32) -> Self {
        Self::clamped(
            i32::from(self.0)
                .saturating_add(delta)
                .clamp(i32::from(Self::MIN), i32::from(Self::MAX)) as u8,
        )
    }
}

/// Durable scale setting, including the offset format used by older saves.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GuiScaleModifier {
    Percent(GuiScalePercent),
    LegacyOffset(i8),
}

impl Default for GuiScaleModifier {
    fn default() -> Self {
        Self::Percent(GuiScalePercent::DEFAULT)
    }
}

impl GuiScaleModifier {
    /// Whether this setting always resolves to the optimal desktop scale.
    pub fn is_default(self) -> bool {
        matches!(self, Self::Percent(p) if p == GuiScalePercent::DEFAULT)
            || matches!(self, Self::LegacyOffset(offset) if offset >= 0)
    }

    /// Decodes a scale key when present. Serde's field default handles an omitted key.
    pub fn deserialize_saved_key<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
    where
        D: serde::Deserializer<'de>,
        T: serde::Deserialize<'de>,
    {
        T::deserialize(deserializer).map(Some)
    }

    /// Decodes the saved keys, preferring an explicit percentage.
    pub fn from_saved(
        percent: Option<u16>,
        offset: Option<i8>,
    ) -> Result<Option<Self>, &'static str> {
        if let Some(percent) = percent {
            let percent = u8::try_from(percent)
                .ok()
                .and_then(GuiScalePercent::new)
                .ok_or("GUI scale percentage must be between 1 and 200")?;
            Ok(Some(Self::Percent(percent)))
        } else {
            Ok(offset.map(Self::LegacyOffset))
        }
    }

    /// Returns exactly one scale key and preserves legacy offsets verbatim.
    pub fn saved(self) -> (Option<u16>, Option<i8>) {
        match self {
            Self::Percent(percent) => (Some(u16::from(percent.get())), None),
            Self::LegacyOffset(offset) => (None, Some(offset)),
        }
    }
}

/// Optimal desktop GUI scale for a physical viewport.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DesktopGuiScale {
    optimal: u8,
}

impl DesktopGuiScale {
    #[must_use]
    pub fn for_window(physical: [u32; 2]) -> Self {
        Self {
            optimal: gui_scale(physical, None) as u8,
        }
    }

    /// The vanilla desktop login and legacy preference offset range.
    #[must_use]
    pub fn offsets(self) -> std::ops::RangeInclusive<i8> {
        let minimum = self.optimal.div_ceil(2);
        (minimum as i8 - self.optimal as i8)..=0
    }

    /// Resolves a legacy offset within the viewport's native range.
    #[must_use]
    pub fn scale_for_offset(self, offset: i8) -> u8 {
        let minimum = *self.offsets().start();
        (self.optimal as i8 + offset.clamp(minimum, 0)) as u8
    }

    /// Resolves the physical GUI scale for layout and drawing.
    pub fn scale(self, modifier: GuiScaleModifier) -> f32 {
        match modifier {
            GuiScaleModifier::Percent(percent) => {
                f32::from(self.optimal) * f32::from(percent.get())
                    / f32::from(GuiScalePercent::DEFAULT.get())
            }
            GuiScaleModifier::LegacyOffset(offset) => f32::from(self.scale_for_offset(offset)),
        }
    }

    /// The whole GUI scale a modifier resizes: the optimal one for a percentage.
    pub fn native_scale(self, modifier: GuiScaleModifier) -> f32 {
        match modifier {
            GuiScaleModifier::Percent(_) => f32::from(self.optimal),
            GuiScaleModifier::LegacyOffset(_) => self.scale(modifier),
        }
    }

    /// Displays a legacy offset as the nearest percentage for this viewport.
    pub fn percent(self, modifier: GuiScaleModifier) -> GuiScalePercent {
        match modifier {
            GuiScaleModifier::Percent(percent) => percent,
            GuiScaleModifier::LegacyOffset(_) => GuiScalePercent::clamped(
                (self.scale(modifier) / f32::from(self.optimal)
                    * f32::from(GuiScalePercent::DEFAULT.get()))
                .round() as u8,
            ),
        }
    }

    /// Converts the setting to the nearest valid vanilla desktop login offset.
    pub fn login_offset(self, modifier: GuiScaleModifier) -> i8 {
        let offset = match modifier {
            GuiScaleModifier::Percent(percent)
                if percent.get() >= GuiScalePercent::DEFAULT.get() =>
            {
                0
            }
            GuiScaleModifier::Percent(_) => self.scale(modifier).round() as i8 - self.optimal as i8,
            GuiScaleModifier::LegacyOffset(offset) => offset,
        };
        offset.clamp(*self.offsets().start(), 0)
    }
}
