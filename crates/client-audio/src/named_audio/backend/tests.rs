use super::*;
use crate::audio::engine::MAX_VOICES;
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn short_resampled_voices_hold_hardware_slots_until_the_mixer_pulls() {
    use crate::audio::voice::{Pcm, VoiceShared};

    let (controller, mut hardware) = mixer(2, 44_100);
    let mut device = AudioDevice {
        test_output: Some(controller),
        ..AudioDevice::disabled()
    };
    let _capture = device.start_capture();
    device.stop_capture();
    assert!(!device.is_capturing());

    let pcm = Arc::new(Pcm {
        channels: 1,
        rate: MIXER_RATE,
        samples: Arc::new([512]),
    });
    let mut staged = Vec::new();
    for batch in 0..4 {
        staged.extend(
            (0..MAX_VOICES).map(|_| {
                VoiceSource::new(Arc::clone(&pcm), VoiceShared::new(1.0, 0.0, 1.0), false)
            }),
        );
        assert!(device.submit_hardware_voices(&mut staged));
        assert_eq!(staged.len(), batch * MAX_VOICES);
    }

    let expected = MAX_VOICES as f32 * (512.0 / 32768.0);
    assert_eq!(hardware.next(), Some(expected));
    assert_eq!(hardware.next(), Some(expected));
    assert_eq!(hardware.next(), None);
    assert_eq!(hardware.next(), None);
    assert!(device.submit_hardware_voices(&mut staged));
    assert_eq!(staged.len(), 2 * MAX_VOICES);
    assert_eq!(hardware.next(), Some(expected));
}

#[test]
fn an_output_opens_on_its_own_thread_and_drops_there_once_released() {
    struct Stream(std::thread::ThreadId, Arc<AtomicBool>);
    impl Drop for Stream {
        fn drop(&mut self) {
            assert_eq!(std::thread::current().id(), self.0, "stream left its owner");
            self.1.store(true, Ordering::SeqCst);
        }
    }
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let dropped = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&dropped);
    let (opening, owner) = open_on_owner_thread(
        move || {
            wait.recv().unwrap();
            let owner = std::thread::current().id();
            Some((Stream(owner, flag), owner))
        },
        |_| {},
    )
    .unwrap();
    // The caller returned while the open is still blocked.
    assert!(matches!(
        opening.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Empty)
    ));
    go.send(()).unwrap();
    let (opener, release) = opening.recv().unwrap().unwrap();
    assert_ne!(opener, std::thread::current().id());
    assert!(!dropped.load(Ordering::SeqCst));
    drop(release);
    owner.join().unwrap();
    assert!(dropped.load(Ordering::SeqCst));
}

#[test]
fn a_failed_background_open_leaves_the_device_disabled() {
    let (opening, owner) =
        open_on_owner_thread(|| None::<((), native::SharedOutput)>, |_| {}).unwrap();
    let mut device = AudioDevice {
        opening: Some(opening),
        ..AudioDevice::disabled()
    };
    owner.join().unwrap();
    assert!(!device.available());
    assert!(!device.is_opening());
    assert_eq!(device.sample_rate(), MIXER_RATE);
}

#[test]
fn readiness_queries_return_before_the_open_is_released() {
    let (opened, opening) = mpsc::channel();
    let (polled, results) = mpsc::channel();
    let (finish, finished) = mpsc::channel();
    let caller = std::thread::spawn(move || {
        let mut device = AudioDevice {
            opening: Some(opening),
            ..AudioDevice::disabled()
        };
        for _ in 0..8 {
            assert!(!device.available());
            assert_eq!(device.sample_rate(), MIXER_RATE);
            assert!(device.is_opening());
        }
        let _ = polled.send(());
        let _ = finished.recv();
        assert!(!device.available());
        assert!(!device.is_opening());
    });
    let completed =
        test_time::wait_until(test_time::DEFAULT_TIMEOUT, || results.try_recv().is_ok());
    // Release even the blocking implementation, so a regression fails without stranding a thread.
    let _ = opened.send(None);
    let _ = finish.send(());
    let joined = caller.join();
    assert!(
        completed,
        "readiness queries waited for the unopened device"
    );
    joined.unwrap();
    eprintln!("delayed open: 8 readiness cycles completed before release");
}

#[test]
fn a_disconnected_opener_is_terminal_and_does_not_reopen() {
    let (opened, opening) = mpsc::channel();
    let mut device = AudioDevice {
        opening: Some(opening),
        ..AudioDevice::disabled()
    };
    assert!(device.is_opening());
    drop(opened);
    for _ in 0..2 {
        assert!(!device.is_opening());
        assert!(!device.available());
        assert!(!device.play_source(rodio::source::Zero::<f32>::new(2, MIXER_RATE)));
    }
}
