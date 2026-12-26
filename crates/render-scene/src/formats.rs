use bevy::render::render_resource::TextureFormat;

/// Default SDR colour for image targets and ordinary window surfaces.
pub const SCENE_COLOR_FORMAT: TextureFormat = TextureFormat::Rgba8UnormSrgb;

/// Metal's asynchronous presentation pool exposes BGRA views of the same SDR colours.
pub const SCENE_BGRA_FORMAT: TextureFormat = TextureFormat::Bgra8UnormSrgb;

/// Colour format used by HDR cameras.
pub const SCENE_HDR_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// Linear-light attachments that built-in scene pipelines can target.
pub const SCENE_FORMATS: [TextureFormat; 3] =
    [SCENE_COLOR_FORMAT, SCENE_HDR_FORMAT, SCENE_BGRA_FORMAT];
