//! Read-only observation of retained animation state.

use super::Animator;

impl Animator {
    /// Let a reader sample these draws at a later time without consuming events, touching
    /// the live controls or restarting chains that cannot fast-forward from a factory clock.
    pub fn preview_for<'a>(&self, nodes: impl IntoIterator<Item = &'a crate::DrawNode>) -> Self {
        let mut preview = Self {
            origin: self.origin,
            destroyed: self.destroyed.clone(),
            fired: self.fired.clone(),
            ..Self::default()
        };
        for anim in nodes.into_iter().filter_map(|node| node.anim.as_deref()) {
            for control in anim
                .own
                .iter()
                .chain(&anim.alpha)
                .chain(&anim.movers)
                .chain(&anim.clip_movers)
            {
                let key = &control.key;
                if !preview.components.contains_key(key)
                    && let Some(component) = self.components.get(key)
                {
                    preview.components.insert(key.clone(), component.clone());
                }
            }
        }
        preview
    }
}
