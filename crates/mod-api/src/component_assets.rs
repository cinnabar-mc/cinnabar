//! Presentation sections embedded in a component and their size limits.

/// Optional top-level component data containing one existing personal panel bundle.
pub const PANEL_BUNDLE_SECTION: &str = "cinnabar:extension/panel-bundle@1";
/// Optional top-level component data containing the same panel bundle compressed as one
/// Brotli stream. A component carries at most one of the two panel bundle versions, and
/// the decompressed JSON keeps the uncompressed bundle's byte limit.
pub const COMPRESSED_PANEL_BUNDLE_SECTION: &str = "cinnabar:extension/panel-bundle@2";
/// Optional top-level component data containing one outline font for the personal panel.
pub const PANEL_FONT_SECTION: &str = "cinnabar:extension/font@1";
/// Maximum source bytes in an embedded or explicitly selected personal panel font.
pub const MAX_PANEL_FONT_BYTES: usize = 2 * 1024 * 1024;
/// Nominal outline-font em size in personal-panel GUI coordinates.
pub const PANEL_FONT_EM_GUI_PIXELS: f32 = 9.0;
/// First private-use character reserved for optional personal-panel icon glyphs.
pub const PANEL_ICON_GLYPH_START: u32 = 0xE800;
/// Maximum number of dense icon glyphs in one personal-panel font.
pub const MAX_PANEL_ICON_GLYPHS: u32 = 64;
/// Optional top-level PNG data replacing the local main-menu logo.
pub const MENU_LOGO_SECTION: &str = "cinnabar:extension/menu-logo@1";
/// Optional top-level UTF-8 text replacing the local menu's product heading.
pub const MENU_TITLE_SECTION: &str = "cinnabar:extension/menu-title@1";
/// Optional top-level UTF-8 copyright and license notices, retained outside executable bytes.
pub const NOTICES_SECTION: &str = "cinnabar:extension/notices@1";
/// Bounded static menu-logo source and decoded image geometry.
pub const MAX_MENU_LOGO_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_MENU_LOGO_WIDTH: u32 = 4096;
pub const MAX_MENU_LOGO_HEIGHT: u32 = 2048;
pub const MAX_MENU_LOGO_PIXELS: u64 = 4 * 1024 * 1024;
/// A menu heading is one bounded, nonempty line of UTF-8 text.
pub const MAX_MENU_TITLE_BYTES: usize = 64;
/// Retained license text has its own static source budget.
pub const MAX_NOTICES_BYTES: usize = 4 * 1024 * 1024;
/// Optional top-level PNG shown beside the component in the Mods library.
pub const ICON_SECTION: &str = "cinnabar:extension/icon@1";

/// Bounded icon source and decoded side length; an icon outside them shows the placeholder.
pub const MAX_ICON_BYTES: usize = 256 * 1024;
pub const MAX_ICON_SIDE: u32 = 256;
/// Optional top-level component data holding the other files of the mod's package: `mod.toml` and
/// every template and texture it declares. Each file is its path, then its contents, both a
/// WebAssembly byte vector (a LEB128 length, then the bytes).
pub const PACKAGE_SECTION: &str = "cinnabar:extension/package@1";
/// Every static asset section stripped from executable component bytes.
pub const COMPONENT_ASSET_SECTIONS: [&str; 8] = [
    PANEL_BUNDLE_SECTION,
    COMPRESSED_PANEL_BUNDLE_SECTION,
    PANEL_FONT_SECTION,
    MENU_LOGO_SECTION,
    MENU_TITLE_SECTION,
    NOTICES_SECTION,
    ICON_SECTION,
    PACKAGE_SECTION,
];
