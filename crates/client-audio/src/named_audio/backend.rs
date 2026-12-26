//! The default hardware output, a recording, or a pull-driven test mixer.
#[cfg(not(target_arch = "wasm32"))]
use native::{Opening, Output, open_default_output, open_on_owner_thread};
use rodio::Source;
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
pub use browser::BrowserAudio;
#[cfg(target_arch = "wasm32")]
use browser::Output;
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::TryRecvError;
#[cfg(all(test, not(target_arch = "wasm32")))]
use std::sync::mpsc::{self, Sender};
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
mod priority;

use crate::audio::{
    engine::MAX_VOICES,
    voice::{VoiceShared, VoiceSource},
};

/// Captured audio is interleaved stereo.
pub const CAPTURE_CHANNELS: u16 = 2;
/// Pull-driven mix of everything played while capturing.
pub type CaptureMixer = rodio::dynamic_mixer::DynamicMixer<f32>;

const MIXER_RATE: u32 = crate::audio::OUTPUT_RATE;

struct CaptureOutput {
    controller: Arc<rodio::dynamic_mixer::DynamicMixerController<f32>>,
    owner: Arc<()>,
}

/// Main-thread access to the default output, capture or an in-memory test mixer.
pub struct AudioDevice {
    /// The default output while its owner thread is still opening it.
    #[cfg(not(target_arch = "wasm32"))]
    opening: Option<Opening>,
    output: Option<Output>,
    sample_rate: u32,
    /// While set, new sources mix into a recording instead of the device.
    capture: Option<CaptureOutput>,
    hardware_voices: Vec<Arc<VoiceShared>>,
    #[cfg(any(test, feature = "test-support"))]
    test_output: Option<Arc<rodio::dynamic_mixer::DynamicMixerController<f32>>>,
}
impl AudioDevice {
    pub fn disabled() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            opening: None,
            output: None,
            sample_rate: MIXER_RATE,
            capture: None,
            hardware_voices: Vec::new(),
            #[cfg(any(test, feature = "test-support"))]
            test_output: None,
        }
    }
    /// Starts opening the default output on its own thread; later uses poll without waiting.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_default_once() -> Self {
        match open_on_owner_thread(open_default_output, native::refresh_output) {
            Ok((opening, _owner)) => Self {
                opening: Some(opening),
                ..Self::disabled()
            },
            Err(error) => {
                bevy::log::warn!(
                    "sound output disabled: audio output thread failed to start: {error}"
                );
                Self::disabled()
            }
        }
    }
    /// Opens Web Audio; a later user gesture resumes its retained context.
    #[cfg(target_arch = "wasm32")]
    pub fn open_default_once() -> Self {
        let Some((output, sample_rate)) = Output::open() else {
            return Self::disabled();
        };
        Self {
            output: Some(output),
            sample_rate,
            ..Self::disabled()
        }
    }
    /// Gives the page gesture and teardown control over the actual mixer stream.
    #[cfg(target_arch = "wasm32")]
    pub fn browser_audio(&self) -> Option<BrowserAudio> {
        self.output.as_ref().and_then(Output::control)
    }
    /// Takes the shared mixer once its owner thread finishes the initial output attempt.
    fn resolve(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(opening) = self.opening.take() else {
                return;
            };
            match opening.try_recv() {
                Ok(Some((shared, release))) => {
                    self.sample_rate = MIXER_RATE;
                    self.output = Some(Output {
                        mixer: shared.mixer,
                        unavailable: shared.unavailable,
                        _release: release,
                    });
                }
                Err(TryRecvError::Empty) => self.opening = Some(opening),
                Ok(None) | Err(TryRecvError::Disconnected) => {}
            }
        }
    }
    /// Whether requests must wait for the device; capture and test mixers are ready immediately.
    pub fn is_opening(&mut self) -> bool {
        if self.available() {
            return false;
        }
        #[cfg(not(target_arch = "wasm32"))]
        return self.opening.is_some();
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Creates a device whose opening fails only after the test releases its channel gate.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn delayed_open() -> (Self, Sender<()>, std::thread::JoinHandle<()>) {
        let (release, wait) = mpsc::channel();
        let (opening, owner) = open_on_owner_thread(
            move || {
                let _ = wait.recv();
                None::<((), native::SharedOutput)>
            },
            |_| {},
        )
        .expect("start test output owner");
        (
            Self {
                opening: Some(opening),
                ..Self::disabled()
            },
            release,
            owner,
        )
    }

    /// Mixer rate that streaming sources should produce before hardware-format conversion.
    pub fn sample_rate(&mut self) -> u32 {
        if self.capture.is_some() {
            return crate::audio::OUTPUT_RATE;
        }
        self.resolve();
        self.sample_rate
    }
    pub fn available(&mut self) -> bool {
        if self.capture.is_some() {
            return true;
        }
        #[cfg(any(test, feature = "test-support"))]
        if self.test_output.is_some() {
            return true;
        }
        self.resolve();
        // Native availability belongs to the retained mixer, including hardware handoffs.
        #[cfg(not(target_arch = "wasm32"))]
        return self.output.is_some();
        #[cfg(target_arch = "wasm32")]
        self.output.as_ref().is_some_and(Output::available)
    }
    /// Whether the default hardware output has stayed unopenable past a default-device
    /// handoff. Sounds keep queuing on the retained mixer meanwhile; capture and test
    /// mixers do not change the answer.
    pub fn output_unavailable(&mut self) -> bool {
        self.resolve();
        #[cfg(not(target_arch = "wasm32"))]
        return self.output.as_ref().is_some_and(Output::unavailable);
        #[cfg(target_arch = "wasm32")]
        false
    }
    /// Only replaces hardware transport; admission and source ownership are real.
    #[cfg(any(test, feature = "test-support"))]
    pub fn memory_mixer() -> (Self, rodio::dynamic_mixer::DynamicMixer<f32>) {
        let (controller, mixer) = rodio::dynamic_mixer::mixer::<f32>(2, MIXER_RATE);
        (
            Self {
                test_output: Some(controller),
                ..Self::disabled()
            },
            mixer,
        )
    }
    /// Diverts new sources into the returned stereo mixer at
    /// [`crate::audio::OUTPUT_RATE`], which the caller pulls at its own pace, until
    /// [`Self::stop_capture`]. Voices bound for hardware keep their destination.
    pub fn start_capture(&mut self) -> CaptureMixer {
        let (controller, mixer) =
            rodio::dynamic_mixer::mixer::<f32>(CAPTURE_CHANNELS, crate::audio::OUTPUT_RATE);
        self.capture = Some(CaptureOutput {
            controller,
            owner: Arc::new(()),
        });
        mixer
    }
    /// Whether new sounds are routed to a recording.
    pub(crate) fn is_capturing(&self) -> bool {
        self.capture.is_some()
    }
    /// Stops routing new sources to the returned mixer, which the caller can continue to pull.
    pub fn stop_capture(&mut self) {
        self.capture = None;
    }
    /// Submits unrouted voices to the active recording, if there is one.
    pub(crate) fn submit_capture_voices(&self, staged: &mut Vec<VoiceSource>) -> bool {
        let Some(capture) = &self.capture else {
            return false;
        };
        for source in staged.drain(..) {
            source.shared().submit(Some(&capture.owner));
            capture.controller.add(source);
        }
        true
    }

    /// Leaves excess hardware voices staged until the hardware mixer releases submitted sources.
    pub(crate) fn submit_hardware_voices(&mut self, staged: &mut Vec<VoiceSource>) -> bool {
        self.hardware_voices.retain(|voice| !voice.finished());
        let count = staged.len().min(MAX_VOICES - self.hardware_voices.len());
        for source in staged.drain(..count) {
            let voice = Arc::clone(source.shared());
            voice.submit(None);
            if !self.play_on_hardware(source) {
                return false;
            }
            self.hardware_voices.push(voice);
        }
        true
    }

    /// Plays an already-stereo f32 source; false when the device is unavailable or rejects it.
    pub fn play_source(&mut self, source: impl Source<Item = f32> + Send + 'static) -> bool {
        if let Some(capture) = &self.capture {
            capture.controller.add(source);
            return true;
        }
        self.play_on_hardware(source)
    }

    /// Submits to the device mixer regardless of recording state.
    fn play_on_hardware(&mut self, source: impl Source<Item = f32> + Send + 'static) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(controller) = &self.test_output {
            controller.add(source);
            return true;
        }
        self.resolve();
        let Some(output) = &self.output else {
            return false;
        };
        output.play_raw(source).is_ok()
    }
}

#[cfg(test)]
mod tests;
