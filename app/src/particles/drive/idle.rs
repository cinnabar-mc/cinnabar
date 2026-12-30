//! Empty frames still process incoming spawns and advance the particle random stream.
use super::*;

/// The last frame must already reflect this atlas, including any patches and retirements.
pub(super) fn already_empty(system: &mut ParticleSystem, frame: &ParticleGpuFrame) -> bool {
    system.emitter_count() == 0
        && frame.instance_count() == 0
        && frame.cave_hidden == 0
        && frame.custom_blends.is_empty()
        && frame.patch_seq == system.atlas().patch_seq()
        && frame
            .base
            .as_ref()
            .is_some_and(|base| Arc::ptr_eq(base, &system.atlas_base()))
}

/// Releases producer storage without marking an unchanged empty frame for extraction.
pub(super) fn trim(system: &mut ParticleSystem, frame: &mut ParticleGpuFrame) {
    if system.trim_idle_draw() {
        for buffers in &mut frame.output_buffers {
            buffers.trim_for_len(0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_frames_retire_burst_publications_without_disturbing_readers() {
        let mut system = ParticleSystem::default();
        let mut frame = ParticleGpuFrame {
            base: Some(system.atlas_base()),
            patch_seq: system.atlas().patch_seq(),
            ..Default::default()
        };
        let burst = [particles::ParticleInstance::default(); 64];
        let readers = frame
            .output_buffers
            .each_mut()
            .map(|buffers| buffers.publish_with(&burst, |_| {}));
        for _ in 1..render_model::CapacityRetention::SHRINK_AFTER {
            assert!(already_empty(&mut system, &frame));
            trim(&mut system, &mut frame);
        }
        assert!(readers.iter().all(|reader| Arc::strong_count(reader) == 2));
        trim(&mut system, &mut frame);
        assert!(readers.iter().all(|reader| Arc::strong_count(reader) == 1));
        assert!(
            readers
                .iter()
                .all(|reader| reader.as_ref() == burst.as_slice())
        );
        assert!(!system.trim_idle_draw());
    }

    #[test]
    fn an_empty_frame_still_publishes_new_atlases_patches_and_retirements() {
        let mut system = ParticleSystem::default();
        let mut frame = ParticleGpuFrame::default();
        assert!(!already_empty(&mut system, &frame));
        frame.base = Some(system.atlas_base());
        frame.patch_seq = system.atlas().patch_seq();
        assert!(already_empty(&mut system, &frame));
        frame.cave_hidden = 1;
        assert!(!already_empty(&mut system, &frame));
        frame.cave_hidden = 0;
        frame.patch_seq = frame.patch_seq.wrapping_add(1);
        assert!(!already_empty(&mut system, &frame));
        frame.patch_seq = system.atlas().patch_seq();
        frame.base = Some(Arc::from([0u8]));
        assert!(!already_empty(&mut system, &frame));
    }
}
