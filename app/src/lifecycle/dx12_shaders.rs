//! Where wgpu's DX12 backend keeps compiled shaders across launches.

use launcher::install_layout::InstallLayout;

/// Names the shader cache directory for wgpu.
#[cfg(windows)]
const DX12_SHADER_CACHE_ENV: &str = "WGPU_DX12_SHADER_CACHE_DIR";

/// Points DX12 at this install's shader cache. Call it before wgpu starts; child processes
/// inherit the choice.
#[cfg(windows)]
pub fn persist_dx12_shaders() {
    // An unresolved layout is reported by `before_run`.
    let Ok(layout) = InstallLayout::discover() else {
        return;
    };
    let configured = std::env::var_os(DX12_SHADER_CACHE_ENV);
    if let Some(dir) = dx12_shader_cache(configured.as_deref(), &layout) {
        // SAFETY: this is Windows-only, where `set_var` is documented as always sound to call, in
        // single-threaded and multi-threaded programs, so threads that `tracy` starts before `main`
        // are fine. Calling it early only ensures wgpu reads the new value.
        unsafe { std::env::set_var(DX12_SHADER_CACHE_ENV, dir) };
    }
}

/// Returns the shader cache directory to set, or `None` when `configured` already decides, where
/// empty turns the cache off, or when the directory is relative.
fn dx12_shader_cache(
    configured: Option<&std::ffi::OsStr>,
    layout: &InstallLayout,
) -> Option<std::path::PathBuf> {
    let dir = layout.dx12_shader_cache_dir();
    (configured.is_none() && dir.is_absolute()).then_some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dx12_shaders_persist_beside_the_pipeline_cache_by_default() {
        let layout = launcher::test_support::scratch("dx12-shader-cache");
        let dir = dx12_shader_cache(None, &layout).unwrap();
        assert!(dir.is_absolute());
        assert_eq!(dir, layout.user_data_root.join("cache/dx12-shader-cache"));
        assert_eq!(dir.parent(), layout.pipeline_cache_dir().parent());
    }

    /// Players and benchmarks redirect the cache with a path and turn it off with an empty value.
    #[test]
    fn a_configured_dx12_shader_cache_is_left_alone() {
        let layout = launcher::test_support::scratch("dx12-shader-cache-set");
        for configured in ["custom-cache", ""] {
            assert_eq!(dx12_shader_cache(Some(configured.as_ref()), &layout), None);
        }
    }

    /// A relative directory would let the working directory choose the bytecode.
    #[test]
    fn a_relative_dx12_shader_cache_is_never_set() {
        let mut layout = launcher::test_support::scratch("dx12-shader-cache-relative");
        layout.user_data_root = "relative".into();
        assert_eq!(dx12_shader_cache(None, &layout), None);
    }
}
