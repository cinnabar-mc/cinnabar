//! One display model per open form. Focus, pointer motion and the caret clock only affect paint.

use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::{FormEngineState, FormModel, FormValue, RemoteImage, ServerFormModel, engine_model};
use crate::ui_runtime::{ServerFormEntry, ServerFormIdentity, Translator, UiRuntime};

#[derive(Default)]
pub(in crate::ui_runtime::presentation::forms) struct ModelCache {
    current: Option<Box<Current>>,
    #[cfg(test)]
    builds: usize,
}

struct Current {
    identity: ServerFormIdentity,
    in_game: bool,
    source: ServerFormModel,
    values: Vec<FormValue>,
    dropdowns: BTreeSet<usize>,
    multiselects: BTreeSet<usize>,
    language: [usize; 3],
    // Keep the tables alive while comparing their addresses.
    _tables: Translator,
    raw: Option<RawSources>,
    images: BTreeMap<String, RemoteImage>,
    loading: bool,
    model: FormModel,
}

/// Structured labels can also read scores, selectors and the local reader's name.
struct RawSources {
    scores: u64,
    owners: BTreeMap<i64, Arc<str>>,
    players: Vec<Arc<str>>,
    reader: Arc<str>,
}

impl RawSources {
    /// Pins only inputs read by the raw text resolver.
    fn capture(runtime: &UiRuntime) -> Self {
        Self {
            scores: runtime.scoreboards().revision(),
            owners: runtime.session.score_owner_names.clone(),
            players: runtime.known_player_names().to_vec(),
            reader: Arc::clone(&runtime.session.local_player_display_name),
        }
    }

    fn matches(&self, runtime: &UiRuntime) -> bool {
        self.scores == runtime.scoreboards().revision()
            && self.owners == runtime.session.score_owner_names
            && self.players == runtime.known_player_names()
            && self.reader == runtime.session.local_player_display_name
    }
}

impl Current {
    /// Values and expanded option lists affect binding independently of the interaction view.
    fn matches(
        &self,
        runtime: &UiRuntime,
        entry: &ServerFormEntry,
        state: &FormEngineState,
    ) -> bool {
        self.identity == entry.identity
            && self.in_game == (runtime.session_id() != 0)
            && self.source == entry.model
            && self.language == runtime.text_generation()
            && self.values == state.values
            && self.dropdowns == state.open_dropdowns
            && self.multiselects == state.open_multiselects
            && self
                .raw
                .as_ref()
                .is_none_or(|sources| sources.matches(runtime))
    }
}

/// The atlas owns the bytes. Binding needs only readiness.
fn status(image: RemoteImage) -> RemoteImage {
    match image {
        RemoteImage::Ready(_) => RemoteImage::ReadyWithoutBody,
        other => other,
    }
}

impl ModelCache {
    /// A loading image can complete between display samples, before it has an atlas entry.
    pub(in crate::ui_runtime::presentation::forms) fn download_finished(
        &self,
        remote: impl Fn(&str) -> RemoteImage,
    ) -> bool {
        self.current.as_ref().is_some_and(|current| {
            current.loading
                && current.images.iter().any(|(url, image)| {
                    *image == RemoteImage::Loading && remote(url) != RemoteImage::Loading
                })
        })
    }

    /// Polls each distinct URL once and publishes all changes in a single model refresh.
    pub(in crate::ui_runtime::presentation::forms) fn get(
        &mut self,
        runtime: &UiRuntime,
        entry: &ServerFormEntry,
        state: &FormEngineState,
        remote: &dyn Fn(&str) -> RemoteImage,
    ) -> Option<(&FormModel, bool)> {
        let mut refresh = true;
        let mut images = BTreeMap::new();
        if let Some(current) = self
            .current
            .as_mut()
            .filter(|c| c.matches(runtime, entry, state))
        {
            refresh = false;
            for (url, image) in &mut current.images {
                let next = status(remote(url));
                refresh |= next != *image;
                *image = next;
            }
            if refresh {
                images = std::mem::take(&mut current.images);
            }
        }
        if refresh {
            self.current = None;
            let images = RefCell::new(images);
            let raw = Cell::new(false);
            let model = engine_model(
                &entry.model,
                state,
                runtime.session_id() != 0,
                &|key| runtime.translation(key),
                &|url| {
                    images
                        .borrow_mut()
                        .entry(url.to_owned())
                        .or_insert_with(|| status(remote(url)))
                        .clone()
                },
                &|text, budget| {
                    if matches!(text, protocol::FormText::Raw(_)) {
                        raw.set(true);
                    }
                    runtime.resolve_form_text(text, budget)
                },
            )?;
            #[cfg(test)]
            {
                self.builds += 1;
            }
            let images = images.into_inner();
            self.current = Some(Box::new(Current {
                identity: entry.identity,
                in_game: runtime.session_id() != 0,
                source: entry.model.clone(),
                values: state.values.clone(),
                dropdowns: state.open_dropdowns.clone(),
                multiselects: state.open_multiselects.clone(),
                language: runtime.text_generation(),
                _tables: runtime.translator(),
                raw: raw.get().then(|| RawSources::capture(runtime)),
                loading: images.values().any(|image| *image == RemoteImage::Loading),
                images,
                model,
            }));
        }
        let current = self.current.as_ref()?;
        Some((&current.model, current.loading))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_runtime::presentation::forms::pack_harness;

    #[test]
    fn a_focused_input_rebuilds_only_on_text_changes() {
        let mut player = player_state::PlayerState::new(1);
        let runtime = pack_harness::action_form(&mut player, "Name", &["A"]);
        let mut entry = runtime.server_forms().active().unwrap().clone();
        let document = r#"{"type":"custom_form","content":[{"type":"input","text":"Name"}]}"#;
        let packet = protocol::test_support::packets::modal_form_request_packet(7, document);
        let Some(protocol::WorldEvent::Ui(protocol::UiEvent::Form(event))) =
            protocol::into_world_event(packet, 0).unwrap()
        else {
            panic!("custom form packet");
        };
        entry.model = event.model;
        let mut state = FormEngineState::for_model(&entry.model);
        state.view.focused = Some("/field".into());
        let mut cache = ModelCache::default();
        for (i, text) in ["A", "A", "Ab", "Ab"].into_iter().enumerate() {
            state.clock = i as f64;
            state.values[0] = FormValue::Text(text.into());
            let remote = |_: &str| RemoteImage::Failed;
            let fresh = engine_model(
                &entry.model,
                &state,
                true,
                &|_| None,
                &remote,
                &|text, budget| runtime.resolve_form_text(text, budget),
            )
            .unwrap();
            assert_eq!(
                cache.get(&runtime, &entry, &state, &remote),
                Some((&fresh, false))
            );
            assert_eq!(cache.builds, i / 2 + 1);
        }
    }

    #[test]
    fn url_completions_publish_together() {
        let mut player = player_state::PlayerState::new(1);
        let images = ["a", "b", "a"].map(|url| Some(protocol::FormButtonImage::Url(url.into())));
        let runtime =
            pack_harness::image_form(&mut player, "Icons", &["A", "B", "C"], images.into());
        let entry = runtime.server_forms().active().unwrap();
        let state = runtime.server_forms().engine();
        let mut cache = ModelCache::default();
        let calls = Cell::new(0);
        let ready = Cell::new(false);
        let remote = |_: &str| {
            calls.set(calls.get() + 1);
            if ready.get() {
                RemoteImage::ReadyWithoutBody
            } else {
                RemoteImage::Loading
            }
        };
        for frame in 0..4 {
            ready.set(frame >= 2);
            let (model, loading) = cache.get(&runtime, entry, state, &remote).unwrap();
            assert_eq!(loading, !ready.get());
            assert_eq!(calls.get(), (frame + 1) * 2);
            let fresh = engine_model(
                &entry.model,
                state,
                true,
                &|_| None,
                &|_| {
                    if ready.get() {
                        RemoteImage::ReadyWithoutBody
                    } else {
                        RemoteImage::Loading
                    }
                },
                &|text, budget| runtime.resolve_form_text(text, budget),
            )
            .unwrap();
            assert_eq!(*model, fresh);
            assert_eq!(cache.builds, if ready.get() { 2 } else { 1 });
        }
    }
}
