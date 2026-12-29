use super::*;
use crate::{find_ffmpeg, tests::SIZE};

static RUNNING: AtomicBool = AtomicBool::new(false);

#[test]
fn unusable_hardware_falls_back_to_software() {
    for choice in [
        EncoderChoice::Auto,
        EncoderChoice::Libx264,
        EncoderChoice::VideoToolbox,
        EncoderChoice::Amf,
        EncoderChoice::Nvenc,
    ] {
        assert_eq!(first_working(choice, |_| false), Encoder::Software);
    }
    assert_eq!(
        first_working(EncoderChoice::Nvenc, |_| true),
        Encoder::Nvenc
    );
    assert_eq!(
        first_working(EncoderChoice::Libx264, |_| panic!("software is not probed")),
        Encoder::Software
    );
    let missing = PathBuf::from("no-such-ffmpeg");
    let mut probe = EncoderProbe::start(missing, EncoderChoice::Auto, Codec::H264, 60, SIZE);
    let mut chosen = None;
    test_time::eventually("a probe without ffmpeg", || {
        chosen = probe.poll();
        chosen.is_some()
    });
    assert_eq!(chosen, Some(Encoder::Software));
    assert_eq!(probe.poll(), None, "an encoder is handed over once");
}

/// Real FFmpeg accepts the probe's arguments for an encoder this machine is known to have.
#[test]
fn a_working_encoder_passes_its_probe() {
    let Ok(ffmpeg) = find_ffmpeg() else {
        eprintln!("missing tool: ffmpeg");
        return;
    };
    let mut command = Command::new(ffmpeg);
    command.args(probe_arguments(Encoder::Software, Codec::H264, 60, SIZE));
    assert!(succeeds_within(
        &mut command,
        test_time::DEFAULT_TIMEOUT,
        &RUNNING
    ));
}

#[cfg(unix)]
mod hanging {
    use super::*;

    /// A stand-in for a wedged driver that writes its process id to `pid` first.
    fn hang(pid: &Path) -> Command {
        let mut command = Command::new("sh");
        command
            .args(["-c", r#"echo $$ > "$0"; exec sleep 600"#])
            .arg(pid);
        command
    }

    fn alive(pid: &str) -> bool {
        Command::new("sh")
            .args(["-c", r#"kill -0 "$0""#, pid])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn a_probe_past_its_deadline_fails() {
        let directory = tempfile::tempdir().unwrap();
        let mut command = hang(&directory.path().join("pid"));
        assert!(!succeeds_within(&mut command, Duration::ZERO, &RUNNING));
    }

    /// The client gives up on a slow start and may quit during one; FFmpeg must not outlive it.
    #[test]
    fn dropping_a_probe_kills_and_reaps_its_process() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("pid");
        let mut command = hang(&path);
        let probe = EncoderProbe::spawn(move |cancelled| {
            succeeds_within(&mut command, Duration::from_secs(600), cancelled);
            Encoder::Software
        });
        let mut pid = String::new();
        test_time::eventually("the hanging process starts", || {
            pid = std::fs::read_to_string(&path).unwrap_or_default();
            pid.ends_with('\n')
        });
        let pid = pid.trim();
        assert!(alive(pid));
        drop(probe);
        assert!(!alive(pid), "process {pid} outlived its probe");
    }
}
