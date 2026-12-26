//! Admitted sources wait here without advancing until an output transport is ready.

use super::{AudioEngine, VoiceSource};
use crate::named_audio::AudioDevice;

/// Sources awaiting playback and the current destination for new admissions.
#[derive(Default)]
pub(super) struct VoiceOutput {
    pub(super) staged: Vec<VoiceSource>,
    pub(super) capturing: bool,
}

impl AudioEngine {
    /// Selects the voice budget before admitting any requests this frame.
    pub(in crate::audio) fn prepare_output(&mut self, device: Option<&AudioDevice>) {
        self.output.capturing = device.is_some_and(AudioDevice::is_capturing);
    }

    /// Retains live sources during opening; cancellation and voice admission bound the queue.
    /// Ready transports consume each source once; absence or failure drops the remaining sources.
    pub(in crate::audio) fn submit_sources(
        &mut self,
        sources: Vec<VoiceSource>,
        device: Option<&mut AudioDevice>,
    ) {
        self.output.staged.extend(sources);
        self.output.staged.retain(|source| !source.cancelled());
        let Some(device) = device else {
            self.output.staged.clear();
            return;
        };
        if device.is_opening() {
            return;
        }
        if !device.submit_voices(&mut self.output.staged) {
            self.output.staged.clear();
            self.stats.backend_failed += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::{engine::SoundRequest, settings::AudioSettings};

    #[test]
    fn staged_cancellations_retire_before_admitting_replacements() {
        let (mut device, release, owner) = AudioDevice::delayed_open();
        let mut engine = super::super::tests::engine(&[("waiting", "ui")]);
        for count in 1..=super::super::MAX_VOICES * 2 {
            engine.stop_named("waiting");
            engine.enqueue(SoundRequest::new("waiting"));
            let sources = engine.pump(None, 0.0, &AudioSettings::default());
            engine.submit_sources(sources, Some(&mut device));
            assert_eq!(engine.output.staged.len(), 1);
            assert_eq!(engine.stats.started, count as u64);
            assert_eq!(engine.stats.voice_limit, 0);
        }
        engine.stop_all();
        let sources = engine.pump(None, 0.0, &AudioSettings::default());
        engine.submit_sources(sources, Some(&mut device));
        assert!(engine.output.staged.is_empty());
        assert!(engine.voices.is_empty());
        drop(release);
        owner.join().unwrap();
    }

    #[test]
    fn priority_stealing_keeps_staged_sources_within_the_voice_limit() {
        let limit = super::super::MAX_VOICES;
        let names: Vec<_> = (0..limit * 2)
            .map(|index| format!("voice{index}"))
            .collect();
        let definitions: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(index, name)| (name.as_str(), if index < limit { "ambient" } else { "ui" }))
            .collect();
        let mut engine = super::super::tests::engine(&definitions);
        let (mut device, release, owner) = AudioDevice::delayed_open();
        for (index, name) in names.iter().enumerate() {
            engine.enqueue(SoundRequest::new(name.as_str()));
            let sources = engine.pump(None, 0.0, &AudioSettings::default());
            engine.submit_sources(sources, Some(&mut device));
            assert_eq!(engine.output.staged.len(), (index + 1).min(limit));
        }
        assert_eq!(engine.stats.started, names.len() as u64);
        assert_eq!(engine.stats.voice_limit, 0);
        drop(release);
        owner.join().unwrap();
    }
}
