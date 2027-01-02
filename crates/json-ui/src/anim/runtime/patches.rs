//! Links sampled opacity to the exact paint output it controls.
use super::{AnimationRecord, Animator};

impl Animator {
    /// Marks the start of a draw that might record a held fade.
    pub fn fade_cursor(&self) -> usize {
        self.recording.as_ref().map_or(0, |r| r.fades.len())
    }

    /// Only a draw with one recorded fade and one output leaf can be patched directly.
    pub fn fade_target(&mut self, cursor: usize, node: usize) {
        if let Some(record) = &mut self.recording
            && record.fades.len() == cursor + 1
        {
            record.fades[cursor].target = Some(node);
        }
    }

    /// Updates the recorded alphas after a fade-only replay failure. On rejection the
    /// caller must discard the paint, including changes accepted before that rejection.
    pub fn patch_fades(
        &self,
        record: &mut AnimationRecord,
        mut apply: impl FnMut(usize, u8, u8) -> bool,
    ) -> bool {
        self.fade_moved
            && record.fades.iter_mut().all(|fade| {
                fade.patch(
                    |key| Some(self.components.get(key)?.written.alpha),
                    &mut apply,
                )
                .is_some()
            })
    }
}
