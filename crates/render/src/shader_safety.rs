use std::borrow::Cow;

use bevy::{prelude::Shader, shader::ValidateShader};

/// Keeps runtime bounds and loop checks enabled for Cinnabar's GPU programs.
///
/// Bevy's ordinary WGSL constructor opts out of these checks. Vertex pulling
/// must not turn a stale GPU address into an unchecked device-memory access.
/// The wgpu GLES backend ignores these checks, so OpenGL relies on a robust-access
/// context, which Android Adreno GLES and Windows OpenGL do not create.
pub(crate) fn from_wgsl(source: impl Into<Cow<'static, str>>, path: impl Into<String>) -> Shader {
    let mut shader = Shader::from_wgsl(source, path);
    shader.validate_shader = ValidateShader::Enabled;
    shader
}

/// Registers an embedded WESL module while retaining its source path and runtime checks.
pub(crate) fn from_wesl(source: impl Into<Cow<'static, str>>, path: impl Into<String>) -> Shader {
    let path = path.into();
    let normalized = path.replace('\\', "/");
    let (owner, relative) = normalized
        .strip_prefix("embedded://")
        .and_then(|embedded| embedded.split_once('/'))
        .unwrap_or_else(|| {
            let relative = normalized.split_once("/src/").map_or_else(
                || normalized.strip_prefix("src/").unwrap_or(&normalized),
                |(_, relative)| relative,
            );
            (env!("CARGO_PKG_NAME"), relative)
        });
    let mut components = Vec::new();
    for component in relative.split('/') {
        match component {
            "" | "." => {}
            ".." => {
                components
                    .pop()
                    .expect("shader path stays within the render crate");
            }
            component => components.push(component),
        }
    }
    let embedded = format!("embedded://{owner}/{}", components.join("/"));
    let mut shader = Shader::from_wesl(source, embedded);
    shader.path = path;
    shader.validate_shader = ValidateShader::Enabled;
    shader
}

/// Both actor and hand shaders pull the same packed Rust instances. Substitute their single
/// layout source before WESL composition, keeping runtime checks enabled.
pub(crate) fn from_actor_wesl(
    source: &str,
    path: impl Into<String>,
    words: usize,
    vertex_words: usize,
) -> Shader {
    from_wesl(
        crate::material_shader::source(source)
            .replace("ACTOR_GPU_INSTANCE_WORDS", &format!("{words}u"))
            .replace("ACTOR_RIG_VERTEX_WORDS", &format!("{vertex_words}u")),
        path,
    )
}

/// Block entities share one packed Rust vertex layout across models and overlays.
pub(crate) fn from_block_entity_wesl(
    source: &str,
    path: impl Into<String>,
    words: usize,
    selection_vertices_per_edge: u32,
) -> Shader {
    from_wesl(
        crate::material_shader::source(source)
            .replace("BLOCK_ENTITY_VERTEX_WORDS", &format!("{words}u"))
            .replace(
                "BLOCK_SELECTION_VERTICES_PER_EDGE",
                &format!("{selection_vertices_per_edge}u"),
            ),
        path,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::PathBuf};

    #[test]
    fn constructor_preserves_source_and_enables_runtime_checks() {
        let source = "@compute @workgroup_size(1) fn main() {}";
        let shader = from_wgsl(source, "checked.wgsl");
        assert!(matches!(shader.validate_shader, ValidateShader::Enabled));
        assert_eq!(shader.path, "checked.wgsl");
        let bevy::shader::Source::Wgsl(actual) = shader.source else {
            panic!("checked constructor must retain WGSL");
        };
        assert_eq!(actual, source);
    }

    #[test]
    fn actor_constructor_substitutes_the_supplied_layout_and_keeps_checks_enabled() {
        let words = std::mem::size_of::<u64>() / std::mem::size_of::<u32>();
        let shader = from_actor_wesl(
            "const WORDS: u32 = ACTOR_GPU_INSTANCE_WORDS;",
            "actor.wesl",
            words,
            words,
        );
        assert!(matches!(shader.validate_shader, ValidateShader::Enabled));
        let bevy::shader::Source::Wesl(actual) = shader.source else {
            panic!("actor constructor must retain WESL");
        };
        assert_eq!(actual, format!("const WORDS: u32 = {words}u;"));
    }

    #[test]
    fn wesl_modules_resolve_imports_after_relative_path_normalization() {
        let path = "crates/render/src/chunk/../lighting.wesl";
        let library = from_wesl("fn light() -> f32 { return 1.0; }", path);
        let root = from_wesl(
            "import render::lighting::light;",
            "crates/render/src/actor.wesl",
        );
        assert_eq!(library.path, path);
        assert_eq!(
            library.import_path,
            bevy::shader::ShaderImport::Custom("render::lighting".into())
        );
        assert!(root.imports.contains(&library.import_path));
        assert!(matches!(library.validate_shader, ValidateShader::Enabled));
        assert!(matches!(root.validate_shader, ValidateShader::Enabled));
    }

    #[test]
    fn embedded_wesl_keeps_its_owner_and_runtime_checks() {
        let path = "embedded://bevy_render/view.wesl";
        let shader = from_wesl("const VALUE: u32 = 1u;", path);
        assert_eq!(shader.path, path);
        assert_eq!(
            shader.import_path,
            bevy::shader::ShaderImport::Custom("bevy_render::view".into())
        );
        assert!(matches!(shader.validate_shader, ValidateShader::Enabled));
    }

    #[test]
    fn custom_shaders_cannot_bypass_checked_constructor() {
        let render_source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src");
        let wrapper = render_source.join("shader_safety.rs");
        let app_source = render_source.join("../../../app/src");
        let mut pending = vec![render_source, app_source];
        let mut checked_files = 0;
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(&directory).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    pending.push(path);
                } else if path.extension().is_some_and(|extension| extension == "rs")
                    && path != wrapper
                {
                    let source = fs::read_to_string(&path).unwrap();
                    assert!(
                        !source.contains("Shader::from_wgsl")
                            && !source.contains("Shader::from_wesl"),
                        "{} bypasses the runtime-checked shader constructor",
                        path.display()
                    );
                    checked_files += 1;
                }
            }
        }
        assert!(
            checked_files > 0,
            "no production shader sources were checked"
        );
    }
}
