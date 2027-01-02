use std::process::Command;

/// Reads launch commands without building assets or starting the game.
fn launch(profile: &str, experiences: bool) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = Command::new("make")
        .current_dir(root)
        .args(["-n", "-o", "assets", "-o", "physics-assets", "play"])
        .arg(format!("PROFILE={profile}"))
        .arg(format!(
            "CINNABAR_DEV_SERVER_EXPERIENCES={}",
            u8::from(experiences)
        ))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn dev_profile_places_the_core_beside_the_client_without_a_developer_server() {
    for (profile, directory) in [("dev", "debug"), ("play", "play"), ("release", "release")] {
        let commands = launch(profile, false);
        assert!(
            commands.contains(&format!("target/{directory}/bedrock-core")),
            "{commands}"
        );
        assert!(!commands.contains("bedrock-local-server"), "{commands}");
        assert!(commands.contains(&format!("build --profile {profile} -p cinnabar")));
        if cfg!(target_os = "macos") {
            assert!(commands.contains(&format!(
                "\"target/{directory}/Cinnabar Dev.app/Contents/MacOS/cinnabar\""
            )));
        } else {
            assert!(commands.contains(&format!("run --profile {profile}")));
        }
    }
}
#[test]
fn every_launch_builds_the_sibling_helper_in_the_selected_profile() {
    for (profile, developer) in [("play", true), ("dev", true), ("play", false)] {
        let commands = launch(profile, developer);
        let build = commands
            .lines()
            .find(|line| line.contains("build") && line.contains("-p mod-host"))
            .expect("a launch must build the helper binary");
        assert!(build.contains(&format!("--profile {profile}")));
        assert!(build.contains("--bin mod-host"));
        let launch = if cfg!(target_os = "macos") {
            commands.find("/Contents/MacOS/cinnabar\"")
        } else {
            commands.find("run --profile")
        }
        .expect("a launch must start the client");
        assert!(commands.find(build).unwrap() < launch);
    }
    // Server media is developer-only, and so is its decoder.
    assert!(launch("play", true).contains("--bin cinnabar-media-helper"));
    assert!(!launch("play", false).contains("--bin cinnabar-media-helper"));
}
