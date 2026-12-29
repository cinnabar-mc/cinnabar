//! The shared presentation imports, linked to either a personal or a bundle-owned state.

use super::*;
use wasmtime::component::{HasSelf, Linker};

impl Instance {
    /// Reads this component's committed set without entering the guest.
    pub(crate) fn hidden_visuals(&self) -> mod_api::presentation::HiddenVisuals {
        self.store.data().environment.hidden_visuals
    }

    /// Reads the committed fog suppression without entering the component.
    pub(crate) fn fog_suppression(&self) -> mod_render::FogSuppression {
        self.store.data().environment.fog_suppression
    }
}

impl State {
    /// Reads committed actor references without copying geometry or waiting for a snapshot.
    pub(crate) fn drawing_entity_keys(
        &self,
    ) -> impl Iterator<Item = mod_render::retained::EntityKey> + '_ {
        self.render.entity_keys()
    }

    /// Links the canonical imports directly to the same host implementation in both contexts.
    pub(crate) fn link_presentation<T: 'static>(
        linker: &mut Linker<T>,
        get: fn(&mut T) -> &mut State,
    ) -> Result<()> {
        cinnabar::world_draw::drawing::add_to_linker::<_, HasSelf<_>>(linker, get)?;
        cinnabar::world_draw::masks::add_to_linker::<_, HasSelf<_>>(linker, get)?;
        cinnabar::world_draw::assets::add_to_linker::<_, HasSelf<_>>(linker, get)?;
        cinnabar::extension::render::add_to_linker::<_, HasSelf<_>>(linker, get)?;
        cinnabar::extension::environment::add_to_linker::<_, HasSelf<_>>(linker, get)?;
        Ok(())
    }

    /// Invalidates all presentation handles before the guest rebuilds for another world.
    pub(crate) fn reset_presentation(&mut self) {
        self.render.revoke();
        if let Some(session) = self.drawing_policy {
            self.render
                .retained
                .bind_session(session.connection, session.dimension);
            self.render.masks.bind(session);
        }
        self.environment.surface_rules.clear();
        self.environment.pending_surface_rules = None;
        self.environment.time_override = None;
        self.environment.weather_override = None;
        self.environment.fullbright = false;
        self.environment.fog_suppression = Default::default();
        self.environment.hidden_visuals = Default::default();
        self.environment.pending_hidden_visuals = None;
    }

    /// Installs trusted native actor references before calling any guest import.
    pub(crate) fn bind_presentation(
        &mut self,
        context: &crate::presentation::Context,
    ) -> Result<()> {
        let session = mod_api::drawing::DrawingSession {
            connection: context.connection,
            dimension: context.dimension,
            local: false,
            permissions: self.grants.drawing_permissions(),
        };
        if self.drawing_policy != Some(session) || self.presentation_epoch != Some(context.epoch) {
            self.drawing_policy = Some(session);
            self.presentation_epoch = Some(context.epoch);
            self.reset_presentation();
        }
        let removed = self
            .render
            .entity_keys()
            .filter(|key| !context.live.contains(key))
            .collect::<Vec<_>>();
        self.render
            .update_entities(context.candidates.clone(), &removed)
            .map_err(|error| anyhow::anyhow!("drawing entities: {}", error.detail))?;
        for status in &context.blocks {
            if let Some(block) = self
                .render
                .retained
                .snapshot()
                .geometry
                .get(&status.handle)
                .and_then(|geometry| geometry.blocks())
            {
                block.accept_status(status.revision, status.result);
            }
            if let Some(clip) = self.render.retained.snapshot().clips.get(&status.handle) {
                clip.status.complete(status.result);
            }
        }
        self.render.masks.publish_targets(&context.targets);
        Ok(())
    }

    /// Begins a presentation transaction without altering the last committed snapshot.
    pub(crate) fn begin_presentation(&mut self) {
        self.render.begin_frame();
        self.environment.begin_callback();
        self.environment.pending_weather = None;
        self.environment.pending_time = None;
        self.environment.pending_fullbright = None;
        self.environment.pending_fog_suppression = None;
        self.environment.pending_hidden_visuals = None;
    }

    /// Publishes geometry and environment together after a successful bundle callback.
    pub(crate) fn commit_presentation(&mut self) {
        self.render.commit();
        self.environment.commit();
    }

    /// Includes environment changes in the shared committed presentation identity.
    pub(crate) fn presentation_key(&self) -> crate::presentation::PresentationKey {
        (
            self.render.generation(),
            self.environment.time_override,
            self.environment
                .weather_override
                .map(|weather| match weather {
                    cinnabar::extension::environment::Weather::Clear => [0., 0.],
                    cinnabar::extension::environment::Weather::Rain => [1., 0.],
                    cinnabar::extension::environment::Weather::Thunder => [1., 1.],
                }),
            self.environment.fog_suppression,
            self.environment.hidden_visuals,
        )
    }

    /// Copies portable inputs only; native shader modules and cached bounds remain local.
    pub(crate) fn presentation_output(&self) -> crate::presentation::Output {
        let output = self.render.output();
        crate::presentation::Output {
            drawing: mod_render::retained::transfer::Snapshot::from_resources(
                self.render.retained.snapshot(),
            ),
            primitives: (*output.primitives).clone(),
            passes: output
                .passes
                .iter()
                .map(|pass| crate::presentation::Pass {
                    name: pass.name.clone(),
                    order: pass.order,
                    source: pass.source.to_string(),
                    enabled: pass.enabled,
                    params: pass.params,
                    masks: pass.masks.clone(),
                })
                .collect(),
            masks: output.masks.to_vec(),
            time: self.environment.time_override,
            weather: self.presentation_key().2,
            fog: self.environment.fog_suppression,
            hidden_visuals: self.environment.hidden_visuals,
            scene: Default::default(),
        }
    }
}
