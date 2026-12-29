use super::*;

#[test]
fn launcher_shares_link_key_only_through_the_child_environment() {
    let layout = launcher::test_support::scratch("link-key");
    let command = launcher_command(
        &layout,
        Path::new("core.exe"),
        Path::new("socket"),
        None,
        false,
        None,
        false,
    );
    let key = website_link_env(Path::new("socket"));
    assert!(!key.is_empty());
    assert!(
        command
            .get_envs()
            .any(|(name, value)| name == "CINNABAR_LAUNCHER_LINK_KEY"
                && value == Some(std::ffi::OsStr::new(&key)))
    );
    assert!(
        !command
            .get_args()
            .any(|arg| arg.to_string_lossy().contains(&key))
    );
}
