//! A bound tree owned together with the measurements keyed by its control addresses.
//! Neither can be swapped alone, so one tree's measurements never reach another tree.

use std::sync::Arc;

use crate::{FormRender, LayoutEnv, MeasureCache, ResolvedControl, ViewState, render_bound_gated};

#[cfg(test)]
mod tests;

/// A bound tree ready to lay out, with what its earlier layouts measured.
pub struct BoundTree {
    tree: ResolvedControl,
    measures: MeasureCache,
}

/// A [`BoundTree`] after a layout: its output, shareable with painters, and its measurements.
pub struct LaidTree {
    render: Arc<FormRender>,
    measures: MeasureCache,
}

impl BoundTree {
    /// Takes a freshly bound tree, which has no measurements yet.
    pub fn new(tree: ResolvedControl) -> Self {
        Self {
            tree,
            measures: MeasureCache::default(),
        }
    }

    /// Applies a binder update while keeping the measurement cache paired with this tree.
    pub(crate) fn rebind(
        &mut self,
        root: &Arc<ResolvedControl>,
        data: &Arc<crate::DataSource>,
        library: &dyn crate::ControlLibrary,
        state: &mut crate::BindState,
    ) {
        crate::rebind(
            root,
            data,
            library,
            state,
            &mut self.tree,
            &mut self.measures,
        );
    }

    pub fn control(&self) -> &ResolvedControl {
        &self.tree
    }

    /// Drops every measurement. Required before a layout whose root size, text or texture
    /// measurement differs from the last one's.
    pub fn remeasured(self) -> Self {
        Self::new(self.tree)
    }

    /// Lays the tree out as [`render_bound_gated`] does, reusing what still holds.
    pub fn lay_out_gated(
        self,
        root_size: [f64; 2],
        env: &LayoutEnv,
        state: &ViewState,
    ) -> LaidTree {
        let Self { tree, mut measures } = self;
        let render = render_bound_gated(tree, root_size, env, state, &mut measures);
        LaidTree {
            render: Arc::new(render),
            measures,
        }
    }
}

impl LaidTree {
    pub fn render(&self) -> &Arc<FormRender> {
        &self.render
    }

    /// Controls the layout placed rather than reused; see [`MeasureCache::placed`].
    pub fn placed(&self) -> usize {
        self.measures.placed()
    }

    /// Takes the tree back for another layout. While the output is still shared the tree is
    /// copied to new addresses, so its measurements are dropped.
    pub fn into_bound(self) -> BoundTree {
        match Arc::try_unwrap(self.render) {
            Ok(render) => BoundTree {
                tree: render.bound,
                measures: self.measures,
            },
            Err(shared) => BoundTree::new(shared.bound.clone()),
        }
    }
}
