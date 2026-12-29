//! Maps mod player-list names and spans to roster entries.

use client_ui::ui_runtime::player_roster::RowPresentation;
use std::collections::HashMap;
use ui::mod_presentation::Presentation;

/// Resolves player actors to the listed roster entries they are bound to.
pub(super) fn rows(
    presentation: &Presentation,
    stream: Option<&chunk_pipeline::WorldStream>,
) -> HashMap<[u8; 16], RowPresentation> {
    let mut rows = HashMap::<_, RowPresentation>::new();
    if presentation.roster.is_empty() && presentation.display_names.is_empty() {
        return rows;
    }
    let Some(stream) = stream else { return rows };
    // Two live actors can share a UUID; the roster profile names the one its row belongs to.
    let player_uuid = |id| {
        let (_, uuid) = stream.authority().actor_player_roster_identity(id)?;
        Some(*uuid)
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

    /// Lists one player through the ordered session stream.
    fn list(stream: &mut chunk_pipeline::WorldStream, sequence: u64, uuid: [u8; 16]) {
        stream
            .submit(
                sequence,
                protocol::WorldEvent::Actor(protocol::ActorEvent::PlayerList(
                    protocol::PlayerListUpdateEvent {
                        entries: [protocol::PlayerListEntry::Add {
                            uuid,
                            unique_id: 99,
                            username: "Fixture".into(),
                            verified: true,
                            xuid: "".into(),
                            skin: protocol::PlayerSkin::Unavailable(
                                protocol::PlayerSkinUnavailable::InvalidDimensions,
                            ),
                        }]
                        .into(),
                    },
                )),
            )
            .unwrap();
    }

    /// Only the actor a listed UUID belongs to names and annotates its row while another live
    /// actor shares that UUID.
    #[test]
    fn duplicate_player_uuids_present_only_the_actor_bound_to_the_row() {
        let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        let uuid = [7; 16];
        let player = || protocol::ActorKind::Player {
            uuid,
            username: "Fixture".into(),
        };
        list(&mut stream, 1, uuid);
        spawn(&mut stream, 2, player());
        spawn(&mut stream, 3, player());
        let authority = stream.authority();
        assert!(authority.actor(3).is_some() && authority.actor(4).is_some());
        assert!(authority.actor_player_roster_identity(4).is_some());
        let spans = |id: u64| {
            Arc::new(Spans {
                spans: [Span {
                    text: id.to_string().into(),
                    color: [1.; 4],
                }]
                .into(),
                position: SpanPosition::After,
            })
        };
        let present = |ids: &[u64]| Presentation {
            display_names: ids
                .iter()
                .map(|&id| {
                    let player = Some(format!("Alias {id}").into());
                    (
                        id,
                        ByKind {
                            player,
                            other: None,
                        },
                    )
                })
                .collect(),
            roster: ids.iter().map(|&id| (id, spans(id))).collect(),
            ..Default::default()
        };
        assert!(rows(&present(&[3]), Some(&stream)).is_empty());
        for ids in [&[4][..], &[3, 4]] {
            let mapped = rows(&present(ids), Some(&stream));
            assert_eq!(mapped.len(), 1);
            assert_eq!(mapped[&uuid].name.as_deref(), Some("Alias 4"));
            assert_eq!(mapped[&uuid].annotation, Some(spans(4)));
        }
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
        list(&mut stream, 3, [7; 16]);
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
