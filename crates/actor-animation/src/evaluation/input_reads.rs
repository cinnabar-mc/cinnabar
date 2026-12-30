use super::*;

impl VariableLayout {
    /// Binds immutable clip reads and controller weights once per runtime asset catalog.
    pub(super) fn bind_input_reads(&mut self, assets: &RuntimeEntityAssets) {
        self.plans = rig_plans::RigPlans::default();
        self.owner_slots.take();
        self.bind_presentation_inputs(assets);
        self.blink_controller = assets.controllers().iter().position(|controller| {
            assets
                .symbols()
                .get(controller.symbol as usize)
                .is_some_and(|symbol| {
                    symbol.identifier.as_ref() == "controller.animation.persona.blink"
                })
        });
        self.clip_reads = assets
            .animation_clips()
            .iter()
            .map(|clip| {
                let mut reads = std::collections::BTreeSet::new();
                let first = clip.first_channel as usize;
                for channel in
                    &assets.animation_channels()[first..first + clip.channel_count as usize]
                {
                    let first = channel.first_keyframe as usize;
                    for keyframe in &assets.animation_keyframes()
                        [first..first + channel.keyframe_count as usize]
                    {
                        for &expression in keyframe.expressions.iter().flatten() {
                            let expression = &assets.molang_expressions()[expression as usize];
                            let first = expression.first_op as usize;
                            for op in &assets.molang_ops()
                                [first..first + usize::from(expression.op_count)]
                            {
                                let symbol = match op {
                                    MolangOp::LoadVariable(symbol)
                                    | MolangOp::LoadQuery(symbol) => *symbol,
                                    MolangOp::CallQuery(call) => call.symbol,
                                    MolangOp::Coalesce(branch) => branch.symbol,
                                    _ => continue,
                                };
                                if assets.molang_symbols()[symbol as usize].kind
                                    != MolangSymbolKind::Temporary
                                {
                                    reads.insert(symbol);
                                }
                            }
                        }
                    }
                }
                reads.into_iter().collect::<Vec<_>>().into_boxed_slice()
            })
            .collect();
        self.clip_inputs = assets
            .animation_clips()
            .iter()
            .map(|clip| {
                let first = clip.first_channel as usize;
                assets.animation_channels()[first..first + clip.channel_count as usize]
                    .iter()
                    .flat_map(|channel| {
                        let first = channel.first_keyframe as usize;
                        &assets.animation_keyframes()
                            [first..first + channel.keyframe_count as usize]
                    })
                    .flat_map(|key| key.expressions.into_iter().flatten())
                    .fold(PresentationReads::default(), |inputs, expression| {
                        inputs.union(self.expression_inputs(expression as usize))
                    })
            })
            .collect();
        self.state_inputs = assets
            .controller_states()
            .iter()
            .map(|state| {
                let first = state.first_animation as usize;
                assets.controller_animations()[first..first + usize::from(state.animation_count)]
                    .iter()
                    .filter_map(|animation| animation.weight)
                    .fold(PresentationReads::default(), |inputs, weight| {
                        inputs.union(self.expression_inputs(weight as usize))
                    })
            })
            .collect();
    }

    /// Shared authored variable and query reads; expression-local temporaries are excluded.
    pub(crate) fn clip_reads(&self, clip: usize) -> &[u32] {
        self.clip_reads.get(clip).map_or(&[], Box::as_ref)
    }

    /// Constant-time classification of one contributing clip's presentation inputs.
    pub(crate) fn clip_inputs(&self, clip: usize) -> PresentationReads {
        self.clip_inputs
            .get(clip)
            .copied()
            .unwrap_or(PresentationReads {
                frame: true,
                time: true,
                walk: true,
                rotation: true,
                camera: true,
                swing: true,
            })
    }

    /// Presentation inputs of one state's weights, including gates that currently return zero.
    pub(crate) fn state_inputs(&self, state: usize) -> PresentationReads {
        self.state_inputs.get(state).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blink_index_belongs_to_the_bound_catalog() {
        let mut compiled = crate::rig_plans::tests::controller_compiled();
        let symbol = compiled.controllers[0].symbol as usize;
        compiled.symbols[symbol].identifier = "controller.animation.persona.blink".into();
        let assets = Arc::new(RuntimeEntityAssets::from_compiled(compiled).unwrap());
        let mut layout = VariableLayout::new(&assets);
        assert_eq!(layout.blink_controller, Some(0));
        let ordinary =
            RuntimeEntityAssets::from_compiled(crate::rig_plans::tests::controller_compiled())
                .unwrap();
        layout.bind_input_reads(&ordinary);
        assert_eq!(layout.blink_controller, None);
    }

    #[test]
    fn rebinding_input_reads_retires_rig_plans_and_disables_admission() {
        let assets = crate::test_support::counting_random_assets();
        let mut layout = VariableLayout::new(&assets);
        let original = layout.rig_plan(&assets, 0, 0).unwrap();
        assert!(Arc::ptr_eq(
            &original,
            &layout.rig_plan(&assets, 0, 0).unwrap()
        ));
        layout.bind_input_reads(&assets);
        let rebuilt = layout.rig_plan(&assets, 0, 0).unwrap();
        assert!(!Arc::ptr_eq(&original, &rebuilt));
        assert!(!Arc::ptr_eq(
            &rebuilt,
            &layout.rig_plan(&assets, 0, 0).unwrap()
        ));
    }
}
