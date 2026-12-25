//! Hardcore heart sprites, which the pinned HUD carrier does not hold.

use crate::HudTextureRole;

macro_rules! hardcore_hearts {
    ($($role:ident => $path:literal,)+) => {
        /// Hardcore-style heart sprites.
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum HudExtraRole { $($role,)+ }
        impl HudExtraRole {
            /// Pack-relative source PNG.
            pub const fn source_path(self) -> &'static str { match self { $(Self::$role => $path,)+ } }
            /// The hardcore counterpart of a standard foreground role.
            pub const fn for_heart(role: HudTextureRole) -> Option<Self> {
                match role { $(HudTextureRole::$role => Some(Self::$role),)+ _ => None }
            }
        }
    };
}

hardcore_hearts! {
    HeartFull => "textures/ui/hardcore/heart.png",
    HeartHalf => "textures/ui/hardcore/heart_half.png",
    HeartFlashFull => "textures/ui/hardcore/heart_flash.png",
    HeartFlashHalf => "textures/ui/hardcore/heart_flash_half.png",
    PoisonHeartFull => "textures/ui/hardcore/poison_heart.png",
    PoisonHeartHalf => "textures/ui/hardcore/poison_heart_half.png",
    PoisonHeartFlashFull => "textures/ui/hardcore/poison_heart_flash.png",
    PoisonHeartFlashHalf => "textures/ui/hardcore/poison_heart_flash_half.png",
    WitherHeartFull => "textures/ui/hardcore/wither_heart.png",
    WitherHeartHalf => "textures/ui/hardcore/wither_heart_half.png",
    WitherHeartFlashFull => "textures/ui/hardcore/wither_heart_flash.png",
    WitherHeartFlashHalf => "textures/ui/hardcore/wither_heart_flash_half.png",
    FreezeHeartFull => "textures/ui/hardcore/freeze_heart.png",
    FreezeHeartHalf => "textures/ui/hardcore/freeze_heart_half.png",
    FreezeHeartFlashFull => "textures/ui/hardcore/freeze_heart_flash.png",
    FreezeHeartFlashHalf => "textures/ui/hardcore/freeze_heart_flash_half.png",
    AbsorptionHeartFull => "textures/ui/hardcore/absorption_heart.png",
    AbsorptionHeartHalf => "textures/ui/hardcore/absorption_heart_half.png",
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_heart_foregrounds_have_a_hardcore_counterpart() {
        let full = HudExtraRole::for_heart(HudTextureRole::HeartFull).unwrap();
        assert_eq!(full, HudExtraRole::HeartFull);
        assert_eq!(full.source_path(), "textures/ui/hardcore/heart.png");
        assert_eq!(HudExtraRole::for_heart(HudTextureRole::Crosshair), None);
    }
}
