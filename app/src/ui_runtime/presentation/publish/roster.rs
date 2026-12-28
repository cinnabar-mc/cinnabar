//! Maps mod player-list names and spans to roster entries.

use client_ui::ui_runtime::player_roster::RowPresentation;
use std::collections::HashMap;
use ui::mod_presentation::Presentation;

/// Resolves only player actors known in this session to their roster UUIDs.
pub(super) fn rows(
    presentation: &Presentation,
    stream: Option<&chunk_pipeline::WorldStream>,
) -> HashMap<[u8; 16], RowPresentation> {
    let mut rows = HashMap::<_, RowPresentation>::new();
    let Some(stream) = stream else { return rows };
    let player_uuid = |id| match &stream.authority().actor(id)?.kind {
        protocol::ActorKind::Player { uuid, .. } => Some(*uuid),
        protocol::ActorKind::Entity { .. } => None,
    };
    for (&id, spans) in &presentation.roster {
        if let Some(uuid) = player_uuid(id) {
            rows.entry(uuid).or_default().annotation = Some(spans.clone());
        }
    }
    for (&id, names) in &presentation.display_names {
        if let Some(name) = &names.player
            && let Some(uuid) = player_uuid(id)
        {
            rows.entry(uuid).or_default().name = Some(name.clone());
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use ui::mod_presentation::{ByKind, Span, SpanPosition, Spans};

    /// Spawns one actor of the given kind through the ordered session stream.
    fn spawn(stream: &mut chunk_pipeline::WorldStream, sequence: u64, kind: protocol::ActorKind) {
        stream
            .submit(
                sequence,
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(
                    protocol::ActorSpawnEvent {
                        dimension: 0,
                        unique_id: sequence as i64 + 1,
                        runtime_id: sequence + 1,
                        kind,
                        position: [0.; 3],
                        velocity: [0.; 3],
                        pitch: 0.,
                        yaw: 0.,
                        head_yaw: 0.,
                        body_yaw: 0.,
                        held_item: Default::default(),
                        metadata: [].into(),
                        attributes: [].into(),
                        properties: [].into(),
                        links: [].into(),
                    },
                )),
            )
            .unwrap();
    }

    /// Player runtime IDs map to their roster UUID; mobs and unknown actors draw nothing.
    #[test]
    fn display_names_and_spans_follow_player_runtime_ids_to_their_uuid() {
        let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        spawn(
            &mut stream,
            1,
            protocol::ActorKind::Player {
                uuid: [7; 16],
                username: "Fixture".into(),
            },
        );
        spawn(
            &mut stream,
            2,
            protocol::ActorKind::Entity {
                identifier: "minecraft:zombie".into(),
            },
        );
        let spans = Arc::new(Spans {
            spans: [Span {
                text: "3".into(),
                color: [1.; 4],
            }]
            .into(),
            position: SpanPosition::After,
        });
        let presentation = Presentation {
            display_names: [2, 3, 9]
                .into_iter()
                .map(|id| {
                    (
                        id,
                        ByKind {
                            player: Some("Alias".into()),
                            other: None,
                        },
                    )
                })
                .collect(),
            roster: [2, 3, 9]
                .into_iter()
                .map(|runtime_id| (runtime_id, Arc::clone(&spans)))
                .collect(),
            ..Default::default()
        };
        let mapped = rows(&presentation, Some(&stream));
        assert_eq!(mapped.len(), 1);
        assert_eq!(mapped[&[7; 16]].annotation, Some(spans));
        assert_eq!(mapped[&[7; 16]].name.as_deref(), Some("Alias"));
        assert!(rows(&presentation, None).is_empty());
    }
}
