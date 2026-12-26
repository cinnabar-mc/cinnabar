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
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::TryRecvError;
#[cfg(all(test, not(target_arch = "wasm32")))]
use std::sync::mpsc::{self, Sender};
use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, Ordering},
};
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
mod priority;

use crate::audio::voice::{VoiceShared, VoiceSource, observe_voices};

mod mixer;
pub use mixer::CaptureMixer;
use mixer::{MixerInput, Route, mixer};

/// Captured audio is interleaved stereo.
pub const CAPTURE_CHANNELS: u16 = 2;

const MIXER_RATE: u32 = crate::audio::OUTPUT_RATE;

struct CaptureOutput {
    controller: Arc<MixerInput>,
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
    capture_active: Arc<AtomicBool>,
    #[cfg(any(test, feature = "test-support"))]
    test_output: Option<Arc<MixerInput>>,
}
impl AudioDevice {
    pub fn disabled() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            opening: None,
            output: None,
            sample_rate: MIXER_RATE,
            capture: None,
            capture_active: Arc::default(),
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
    pub fn memory_mixer() -> (Self, CaptureMixer) {
        let (controller, mixer) = mixer(CAPTURE_CHANNELS, MIXER_RATE);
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
        let (controller, mixer) = mixer(CAPTURE_CHANNELS, MIXER_RATE);
        self.capture = Some(CaptureOutput {
            controller,
            owner: Arc::new(()),
        });
        self.capture_active.store(true, Ordering::Relaxed);
        mixer
    }
    /// Whether new sounds are routed to a recording.
    pub(crate) fn is_capturing(&self) -> bool {
        self.capture.is_some()
    }
    /// Lets the engine observe route changes while the selected device exists.
    pub(crate) fn capture_status(&self) -> Weak<AtomicBool> {
        Arc::downgrade(&self.capture_active)
    }
    /// Stops routing new sources to the returned mixer, which the caller can continue to pull.
    pub fn stop_capture(&mut self) {
        self.capture = None;
        self.capture_active.store(false, Ordering::Relaxed);
    }
    /// Submits unrouted voices to the active recording, if there is one.
    pub(crate) fn submit_capture_voices(&self, staged: &mut Vec<VoiceSource>) -> bool {
        let Some(capture) = &self.capture else {
            return false;
        };
        for source in staged.drain(..) {
            let voice = Arc::clone(source.shared());
            capture
                .controller
                .submit(source, &[voice], Route::Capture(&capture.owner));
        }
        true
    }

    /// Leaves excess hardware voices staged until the hardware mixer releases submitted sources.
    pub(crate) fn submit_hardware_voices(&mut self, staged: &mut Vec<VoiceSource>) -> bool {
        if staged.is_empty() {
            return true;
        }
        let Some(output) = self.hardware_input() else {
            return false;
        };
        let count = staged.len().min(output.free());
        for source in staged.drain(..count) {
            let voice = Arc::clone(source.shared());
            output.submit(source, &[voice], Route::Hardware);
        }
        true
    }

    /// Plays a source when its destination has capacity. Adapters that forward source metadata
    /// or iterator size queries keep engine voice controls. Use [`Self::play_adapted_voice`]
    /// when the adapter hides those queries.
    pub fn play_source(&mut self, source: impl Source<Item = f32> + Send + 'static) -> bool {
        let voices = observe_voices(&source);
        self.route_source(source, &voices)
    }

    /// Applies an adapter while preserving the engine voice's routing and stop controls.
    pub fn play_adapted_voice<S: Source<Item = f32> + Send + 'static>(
        &mut self,
        voice: VoiceSource,
        adapt: impl FnOnce(VoiceSource) -> S,
    ) -> bool {
        let shared = Arc::clone(voice.shared());
        self.route_source(voice.controlled(adapt), &[shared])
    }

    fn route_source(
        &mut self,
        source: impl Source<Item = f32> + Send + 'static,
        voices: &[Arc<VoiceShared>],
    ) -> bool {
        if let Some(capture) = &self.capture {
            capture
                .controller
                .submit(source, voices, Route::Capture(&capture.owner))
        } else {
            self.hardware_input()
                .is_some_and(|output| output.submit(source, voices, Route::DirectHardware))
        }
    }

    /// Routes the media stream, which already holds its own single-stream permit.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn play_media_source(&mut self, source: crate::audio::media::MediaSource) -> bool {
        if let Some(capture) = &self.capture {
            capture.controller.submit(source, &[], Route::Media)
        } else {
            self.hardware_input()
                .is_some_and(|output| output.submit(source, &[], Route::Media))
        }
    }

    fn hardware_input(&mut self) -> Option<&MixerInput> {
        self.resolve();
        #[cfg(any(test, feature = "test-support"))]
        if let Some(output) = &self.test_output {
            return Some(output);
        }
        #[cfg(not(target_arch = "wasm32"))]
        return self.output.as_ref().map(|output| output.mixer.as_ref());
        #[cfg(target_arch = "wasm32")]
        self.output.as_ref()?.input()
    }
}

#[cfg(test)]
mod tests;
