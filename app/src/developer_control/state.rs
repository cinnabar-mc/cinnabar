//! State queries and the conditions `wait_for` polls each frame.

use std::time::{Duration, Instant};

use bevy::prelude::*;
use client_shell::ui_resources::UiRuntimeResource;
use client_ui::ui_runtime::{presentation::forms::scene_policy::MenuScene, scene_stack::SceneHost};
use developer_control::{input::bedrock_forward, protocol::Condition, server::Reply};
use serde_json::{Value, json};

use super::{camera::ScriptedCamera, capture::Recording};
use {
    client_presentation::local_player::LocalViewPose, client_shell::menu::MenuRuntime,
    session_world::ClientWorld,
};

/// Waits without a timeout give up after this long so a controller is never wedged.
const DEFAULT_WAIT: Duration = Duration::from_secs(120);
/// Actors listed in a state snapshot, nearest first.
const MAX_LISTED_ACTORS: usize = 32;
/// Recent chat output is bounded so command tests cannot return a session's entire history.
const MAX_CHAT_ROWS: usize = 16;
const MAX_CHAT_CHARS: usize = 1024;
/// Largest `chunks_loaded` radius, in columns.
const MAX_CHUNK_RADIUS: u32 = 64;

struct Wait {
    condition: Condition,
    deadline: Instant,
    reply: Reply,
}

#[derive(Resource, Default)]
pub(super) struct Waits(Vec<Wait>);

pub(super) fn configure(app: &mut App) {
    app.init_resource::<Waits>()
        .add_systems(First, poll_waits.after(super::dispatch));
}

pub(super) fn wait(world: &mut World, condition: Condition, timeout_ms: Option<u64>, reply: Reply) {
    if let Condition::ChunksLoaded { radius } = condition
        && radius > MAX_CHUNK_RADIUS
    {
        reply.send(Err(format!("radius must be at most {MAX_CHUNK_RADIUS}")));
        return;
    }
    let timeout = timeout_ms.map_or(DEFAULT_WAIT, Duration::from_millis);
    world.resource_mut::<Waits>().0.push(Wait {
        condition,
        deadline: Instant::now() + timeout,
        reply,
    });
}

fn poll_waits(world: &mut World) {
    let waits = std::mem::take(&mut world.resource_mut::<Waits>().0);
    let now = Instant::now();
    let mut kept = Vec::with_capacity(waits.len());
    for wait in waits {
        match evaluate(world, &wait.condition) {
            Ok(detail) => wait
                .reply
                .send(Ok(json!({ "met": true, "detail": detail }))),
            Err(detail) if now >= wait.deadline => wait.reply.send(Err(format!(
                "timed out waiting for {:?}: {detail}",
                wait.condition
            ))),
            Err(_) => kept.push(wait),
        }
    }
    world.resource_mut::<Waits>().0.extend(kept);
}

/// `Ok` with what satisfied the condition, else `Err` with how far off it is.
fn evaluate(world: &World, condition: &Condition) -> Result<Value, String> {
    match condition {
        Condition::InWorld => player_position(world)
            .map(|position| json!({ "position": position }))
            .ok_or_else(|| "no world yet".to_owned()),
        Condition::ChunksLoaded { radius } => {
            let stream = world
                .resource::<ClientWorld>()
                .stream()
                .ok_or("no world yet")?;
            let radius = u16::try_from(*radius).unwrap_or(u16::MAX);
            let position = world.get_resource::<LocalViewPose>().map_or_else(
                || stream.authority().resolved_server_position().position,
                |view| view.feet_translation().to_array(),
            );
            let (loaded, total) = stream.loaded_columns_around(position, radius);
            let detail = json!({ "loaded": loaded, "total": total });
            if loaded == total {
                Ok(detail)
            } else {
                Err(detail.to_string())
            }
        }
        Condition::Screen { name } => {
            let screens = screens(world);
            let top = screens.last().cloned().unwrap_or_default();
            if top.contains(name.as_str()) {
                Ok(json!({ "top": top }))
            } else {
                Err(format!("top screen is {top:?}"))
            }
        }
        Condition::Entity { matches, radius } => {
            let found = actors(world)
                .into_iter()
                .find(|actor| {
                    let named = ["type", "name"].iter().any(|field| {
                        actor[*field]
                            .as_str()
                            .is_some_and(|value| value.contains(matches.as_str()))
                    });
                    let near = radius.is_none_or(|radius| {
                        actor["distance"]
                            .as_f64()
                            .is_some_and(|distance| distance <= f64::from(radius))
                    });
                    named && near
                })
                .ok_or_else(|| format!("no actor matching {matches:?}"))?;
            Ok(found)
        }
        Condition::CameraFinished => match world.get_resource::<ScriptedCamera>() {
            Some(camera) if !camera.finished() => Err(camera.summary().to_string()),
            _ => Ok(json!({})),
        },
        Condition::InventoryReady | Condition::InventorySettled => {
            super::inventory::evaluate(world, condition)
        }
        Condition::Ticks { .. }
        | Condition::Grounded { .. }
        | Condition::Moved { .. }
        | Condition::Dimension { .. }
        | Condition::Health { .. }
        | Condition::Item { .. }
        | Condition::Chat { .. }
        | Condition::Form { .. } => Err("evaluated only by the renderer-free client".to_owned()),
    }
}

fn player_position(world: &World) -> Option<[f32; 3]> {
    let stream = world.resource::<ClientWorld>().stream()?;
    Some(stream.authority().resolved_server_position().position)
}

/// The local player's integer skin ID actor metadata, which `query.skin_id` reads, once the
/// server has sent it.
fn local_skin_id(world: &World) -> Option<i64> {
    let stream = world.resource::<ClientWorld>().stream()?;
    let key = protocol_ids::ActorDataKey::SkinID.wire_value();
    match stream.authority().local_actor()?.metadata.get(&key)? {
        protocol::ActorMetadataValue::Byte(value) => Some(i64::from(*value)),
        protocol::ActorMetadataValue::Short(value) => Some(i64::from(*value)),
        protocol::ActorMetadataValue::Int(value) => Some(i64::from(*value)),
        protocol::ActorMetadataValue::Long(value) => Some(*value),
        _ => None,
    }
}

/// Screen names bottom first, e.g. `Gameplay`, `Hud`, `Chat`, `Menu(Pause)`.
fn screens(world: &World) -> Vec<String> {
    let (Some(ui), Some(player)) = (
        world.get_resource::<UiRuntimeResource>(),
        world.get_resource::<client_state::PlayerRuntime>(),
    ) else {
        return Vec::new();
    };
    let menu = world
        .get_resource::<MenuRuntime>()
        .map(|menu| menu as &dyn MenuScene);
    ui.scenes(player, SceneHost::of(menu, ui))
        .scenes()
        .iter()
        .map(|entry| format!("{:?}", entry.key))
        .collect()
}

fn actors(world: &World) -> Vec<Value> {
    let Some(stream) = world.resource::<ClientWorld>().stream() else {
        return Vec::new();
    };
    let eye = world
        .get_resource::<LocalViewPose>()
        .map_or(Vec3::ZERO, |view| view.eye_translation());
    let authority = stream.authority();
    let mut actors: Vec<(f32, Value)> = authority
        .remote_actors()
        .map(|actor| {
            let distance = Vec3::from_array(actor.position).distance(eye);
            let (kind, name) = match &actor.kind {
                protocol::ActorKind::Player { username, .. } => (
                    assets::facts::entity::NativeEntityClass::Player
                        .identifier()
                        .expect("pinned player identity")
                        .to_owned(),
                    Some(username.to_string()),
                ),
                protocol::ActorKind::Entity { identifier } => (
                    identifier.to_string(),
                    authority
                        .actor_name_tag(actor.unique_id)
                        .map(|name| name.to_string()),
                ),
            };
            let health = authority.actor_health_by_unique(actor.unique_id);
            (
                distance,
                json!({
                    "unique_id": actor.unique_id,
                    "runtime_id": actor.runtime_id,
                    "painting": actor.painting.as_ref().map(|painting| json!({
                        "motive":painting.motive.as_ref(),
                        "direction":format!("{:?}",painting.direction),
                        "size_pixels":assets::painting::motive(&painting.motive).size,
                    })),
                    "type": kind,
                    "name": name,
                    "position": actor.position,
                    "distance": distance,
                    "health": health,
                    "visible_parts": authority.actor_rig(actor.runtime_id).map(|rig| visible_parts(
                        rig.render
                            .iter()
                            .filter(|layer| layer.geometry.is_none())
                            .map(|layer| layer.hidden_bones.as_ref()),
                        rig.bone_names,
                    )),
                }),
            )
        })
        .collect();
    actors.sort_by(|a, b| a.0.total_cmp(&b.0));
    actors.into_iter().map(|(_, actor)| actor).collect()
}

/// Bones of an actor's posed model that at least one drawn layer leaves visible, sorted and
/// deduplicated. Each layer lists the sorted indices into `names` it hides; layers drawing a
/// controller's own geometry index that model instead, so callers leave them out.
fn visible_parts<'a>(
    hidden_by_layer: impl IntoIterator<Item = &'a [u32]>,
    names: &'a [Box<str>],
) -> Vec<&'a str> {
    let mut parts: Vec<&str> = hidden_by_layer
        .into_iter()
        .flat_map(|hidden| {
            names
                .iter()
                .enumerate()
                .filter(move |(index, _)| hidden.binary_search(&(*index as u32)).is_err())
                .map(|(_, name)| name.as_ref())
        })
        .collect();
    parts.sort_unstable();
    parts.dedup();
    parts
}

fn player_motion(world: &World) -> Option<Value> {
    let stream = world.get_resource::<ClientWorld>()?.stream()?;
    let player = world.get_resource::<client_state::PlayerRuntime>()?;
    let physics = world.get_resource::<client_interaction::movement::LocalPhysicsController>()?;
    let authority = stream.authority();
    let rig = authority.actor_rig(stream.local_player_runtime_id())?;
    let java = rig.java;
    let state = physics.state();
    let jump_held = world
        .get_resource::<client_state::SemanticInputSnapshot>()
        .and_then(|input| input.snapshot())
        .map(|input| input.phases[semantic_input::Action::Jump as usize].held);
    let item_use = world.get_resource::<client_interaction::item_use::ItemUseRuntime>();
    let selected_item = player.selected_stack().map(|stack| {
        let profile = authority.item_use_profile(stack.network_id);
        json!({
            "network_id": stack.network_id,
            "identifier": authority.canonical_item_stack(stack)
                .and_then(|item| item.identifier)
                .map(|identifier| identifier.to_string()),
            "use_profile": {
                "kind": profile.kind.map(|kind| format!("{kind:?}")),
                "ticks": profile.ticks,
                "consumption": format!("{:?}", profile.consumption),
                "movement_modifier": profile.movement,
            },
        })
    });
    Some(json!({
        "mode": format!("{:?}", physics.mode()),
        "sprinting": physics.latest_sneak_sprint().map(|(_, sprinting)| sprinting),
        "always_sprint": world.get_resource::<client_state::RuntimeSettings>()
            .map(|settings| settings.user_settings_update().1.gameplay.always_sprint),
        "item_use": {
            "active": item_use.map(|item_use| item_use.is_using()),
            "movement_modifier": item_use.and_then(|item_use| item_use.movement_modifier()),
        },
        "selected_item": selected_item,
        "on_ground": state.map(|state| state.on_ground),
        "spin_attack_ticks": state.and_then(|state| state.spin_attack_ticks),
        "tick": state.map(|state| state.tick),
        "velocity": state.map(|state| [state.velocity.x, state.velocity.y, state.velocity.z]),
        "jump_delay": state.map(|state| state.jump_delay),
        "knockback_sequence": physics.knockback_sequence(),
        "physics_authorized": world.get_resource::<client_interaction::movement::MovementTicker>()
            .map(|movement| movement.physics_is_authorized()),
        "jump_eligible": physics.jump_pulse_eligible(),
        "jump_held": jump_held,
        "flying": player.facts.game_mode_capabilities().map(|abilities| abilities.flight.is_flying()),
        "dimension_transfer": world.get_resource::<ClientWorld>()
            .map(|world| world.dimension_transfer_active()),
        "respawn_input_held": world.get_resource::<ClientWorld>()
            .map(|world| world.respawn_holds_input()),
        "mount_unique_id": player.facts.mount_unique_id(),
        "java": {
            "walked": java.walked,
            "bob": java.bob,
            "chase": java.cape,
            "body_yaw": java.body_yaw,
            "riding": java.riding,
        },
    }))
}

/// Reports the session's admitted resource pack stack and live game definitions.
/// A pack's ID, version and subpack identify its layer without establishing archive provenance.
fn packs(world: &World) -> Option<Value> {
    let stream = world.get_resource::<ClientWorld>()?.stream()?;
    let (server, inputs) = world
        .get_resource::<crate::runtime::network::PackReload>()?
        .server_packs()?;
    let resource_packs = server.packs().iter().map(|pack| json!({
        "id": pack.pack_id().to_string(), "version": pack.version(), "subpack": pack.sub_pack_name(),
    })).collect::<Vec<_>>();
    let player = world.get_resource::<client_state::PlayerRuntime>()?;
    let ledger = world
        .get_resource::<UiRuntimeResource>()?
        .inventory_ledger(player);
    let custom_items = ledger
        .negotiated_item_registry()
        .into_iter()
        .flat_map(|entries| entries.values())
        .filter(|entry| !entry.identifier.starts_with("minecraft:"))
        .count();
    Some(json!({
        "resource_packs": resource_packs,
        "rejected_resource_packs": server.rejections().len(),
        "custom_blocks": inputs.blocks.blocks.len(),
        "custom_items": custom_items,
        "synced_actor_property_schemas": stream.authority().synced_property_schema_count(),
        "experiments": inputs.experiments.iter().map(AsRef::as_ref).collect::<Vec<&str>>(),
    }))
}

pub(super) fn snapshot(world: &World) -> Value {
    let view = world.get_resource::<LocalViewPose>();
    let stream = world.resource::<ClientWorld>().stream();
    let health = world
        .get_resource::<UiRuntimeResource>()
        .and_then(|ui| ui.hud().health())
        .map(|stat| {
            let scale = f32::from(stat.scale());
            json!({
                "current": f32::from(stat.current()) / scale,
                "maximum": f32::from(stat.maximum()) / scale,
            })
        });
    let mut actors = actors(world);
    let actor_count = actors.len();
    actors.truncate(MAX_LISTED_ACTORS);
    let menu = world.get_resource::<MenuRuntime>();
    let menu_snapshot = menu.map(|menu| {
        let view = menu.view();
        json!({
            "visible": menu.is_visible(),
            "screen": format!("{:?}", menu.screen()),
            "connecting": menu.is_connecting(),
            "focused_action": view.focused_action.map(|action| format!("{action:?}")),
            "sign_in_browser": format!("{:?}", view.sign_in_browser),
            "sign_in_fixture": menu.sign_in_fixture_state(),
        })
    });
    let local_mods = crate::modding::developer_state(world);

    let mut snapshot = json!({
        "in_world": stream.is_some(),
        "sign_in": menu.map(|menu| menu.sign_in_status().as_str()),
        "immobile": world.get_resource::<client_state::PlayerRuntime>()
            .map(|player| player.facts.is_immobile()),
        "feet": view.map(|view| view.feet_translation().to_array()),
        "eye": view.map(|view| view.eye_translation().to_array()),
        "server_position": player_position(world),
        "rotation": view.map(|view| {
            let [yaw, pitch] = super::input::view_angles(view);
            json!({ "yaw": yaw, "pitch": pitch })
        }),
        "health": health,
        "form": form_snapshot(world),
        "hud": world.get_resource::<UiRuntimeResource>().map(|ui| hud_snapshot(ui.hud())),
        "java_animations": world.get_resource::<client_presentation::camera::CameraSettingsAuthority>()
            .map(|settings| settings.feel().java_animations),
        "combat_visuals": world.get_resource::<client_presentation::camera::CameraSettingsAuthority>()
            .map(|settings| format!("{:?}", settings.feel().combat_visuals)),
        "perspective": world.get_resource::<client_presentation::camera::CameraSettingsAuthority>()
            .map(|settings| format!("{:?}", settings.perspective())),
        "view_tilt": world.get_resource::<client_presentation::camera::CameraSettingsAuthority>()
            .map(|settings| {
                let tilt = settings.view_tilt();
                json!({
                    "roll_degrees": tilt.map(|tilt| tilt.roll_degrees),
                    "pitch_degrees": tilt.map(|tilt| tilt.pitch_degrees),
                    "hurt_shake_intensity": settings.hurt_shake_intensity(),
                })
            }),
        "dimension": stream.map(|stream| stream.current_dimension()),
        "chunks": stream.map(|stream| json!({
            "loaded_columns": stream.loaded_column_count(),
            "render_distance_blocks": stream.render_distance_blocks(),
        })),
        "actor_count": actor_count,
        "actors": actors,
        "actor_draw": super::actors::snapshot(world),
        "hand_draw": super::actors::hand_snapshot(world),
        "player_motion": player_motion(world),
        "local_mods": local_mods,
        "primitive_shapes": crate::primitive_shapes::snapshot(world),
        "sidebar": world.get_resource::<UiRuntimeResource>()
            .and_then(|ui| super::scoreboards::snapshot(ui.scoreboards())),
        "screens": screens(world),
        "menu": menu_snapshot,
        "dressing_room": menu.map(|menu| {
            let view = menu.view();
            let room = &view.dressing_room;
            json!({
                "selected": room.selected,
                "selected_cape": room.selected_cape,
                "section": format!("{:?}", room.section),
                "editor": room.editor.as_ref().map(|editor| json!({"mode": format!("{:?}", editor.mode), "target": format!("{:?}", editor.target), "draft": editor.draft})),
                "capes": room.capes.iter().map(|cape| json!({"id": cape.id, "name": cape.name, "imported": cape.imported})).collect::<Vec<_>>(),
                "busy": room.busy,
                "message": room.message,
                "skins": room.skins.iter().map(|skin| json!({
                    "id": skin.id, "name": skin.name, "model": skin.model,
                    "imported": skin.imported,
                })).collect::<Vec<_>>(),
            })
        }),
        "skin": world.get_resource::<client_shell::player_skin::LocalPlayerSkin>().map(|skin| json!({
            "width": skin.width, "height": skin.height, "arm_size": skin.skin_model.arm_size(),
            "content_hash": skin.rgba8.content_hash(),
            "cape": skin.cape.as_ref().map(|cape| json!({"width": cape.width, "height": cape.height})),
        })),
        "menu_preview": world.get_resource::<client_shell::ui_resources::UiPresentationResource>().map(|ui| json!({
            "angles": ui.menu_player_preview_angles(),
            "bounds": ui.menu_player_preview_bounds().map(|bounds| [
                bounds.min().x(), bounds.min().y(), bounds.max().x(), bounds.max().y(),
            ]),
        })),
        "driven": world.contains_resource::<client_state::DrivenInput>(),
        "camera": world.get_resource::<ScriptedCamera>().map(ScriptedCamera::summary),
        "server_camera": world.get_resource::<client_presentation::camera::ServerCameraView>().map(|camera| json!({
            "active": camera.is_active(),
            "preset": camera.active_preset_name(),
            "base_preset": camera.active_base_preset_name(),
            "pose_override": camera.has_pose_override(),
            "fade": camera.fade_overlay(),
            "skips": format!("{:?}", camera.skips()),
        })),
        "aim_assist": aim_assist(world),
        "cave_visibility": world.get_resource::<session_world::visibility::CaveVisibilityCache>()
            .map(session_world::visibility::CaveVisibilityCache::telemetry_snapshot),
        "recording": world.get_resource::<Recording>().map(Recording::summary),
        "game_seconds": world.resource::<Time>().elapsed_secs_f64(),
        "frame_count": world.get_resource::<bevy::diagnostic::FrameCount>().map(|count| count.0),
    });
    // Keep added diagnostics outside the large snapshot macro's expansion budget.
    snapshot["packs"] = packs(world).unwrap_or(Value::Null);
    snapshot["placement_frames"] = json!(
        world
            .get_resource::<client_interaction::block_use::BlockUseRuntime>()
            .map(|runtime| json!({
                "committed": runtime.prediction_frames.committed_frame,
                "staged": runtime.prediction_frames.staged_frame,
                "upload_acknowledged": runtime.prediction_frames.upload_acknowledged_frame,
            }))
    );
    snapshot["frame_stats"] = frame_stats(world);
    snapshot["reflex"] = world
        .get_resource::<render::ReflexRuntime>()
        .map_or(Value::Null, |runtime| {
            reflex_status(runtime.status(Instant::now()))
        });
    snapshot["recent_performance"] = recent_performance(world);
    snapshot["terrain_culling"] = json!({
        "occlusion_enabled": world.get_resource::<render_scene::ChunkOcclusionCulling>().map(|preference| preference.0),
        "sections": world.get_resource::<session_world::visibility::CaveVisibilityCache>().map(|cache| json!({
            "resident": cache.rendered.len(),
            "cave_visible": cache.visible_rendered,
        })),
    });
    snapshot["skin_id"] = json!(local_skin_id(world));
    snapshot["inventory"] = super::inventory::snapshot(world);
    snapshot["client_part_screens"] = json!(crate::server_experiences::developer_screens(world));
    snapshot["chat"] = json!(world.get_resource::<UiRuntimeResource>().map(|ui| {
        let messages = ui.chat().messages();
        messages
            .iter()
            .skip(messages.len().saturating_sub(MAX_CHAT_ROWS))
            .map(|message| {
                message
                    .message
                    .chars()
                    .take(MAX_CHAT_CHARS)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
    }));
    snapshot["vision"] = world
        .get_resource::<client_presentation::camera::VisionEffects>()
        .map(|vision| {
            json!({"night_vision": vision.night_vision,
            "blindness": vision.blindness, "darkness": vision.darkness})
        })
        .unwrap_or(Value::Null);
    snapshot["aim_forward"] = json!(view.map(aim_forward));
    snapshot
}

/// Unit forward vector of the angles `rotation` reports. Picks instead follow the look vector
/// quantized by the game's sine table.
fn aim_forward(view: &LocalViewPose) -> [f32; 3] {
    let [yaw, pitch] = super::input::view_angles(view);
    bedrock_forward(yaw, pitch)
}

/// The HUD text a scripted test reads: the title and subtitle until they are
/// cleared, then empty, and the action bar until its title timing ends or it is
/// cleared, then null. A pack that keeps the action bar drawn longer than that
/// timing, or still binds a cleared title's text, is not reflected.
fn hud_snapshot(hud: &ui::HudStore) -> Value {
    json!({
        "title": hud.title_request().map_or("", |title| title.text.as_ref()),
        "subtitle": hud.subtitle_request().map_or("", |subtitle| subtitle.text.as_ref()),
        "action_bar": hud.actionbar().map(|bar| bar.text.as_ref()),
    })
}

/// Exposes the active form's rendered input targets in window coordinates for headless checks.
fn form_snapshot(world: &World) -> Option<Value> {
    let entry = world
        .get_resource::<UiRuntimeResource>()?
        .server_forms()
        .active()?;
    let presentation =
        world.get_resource::<client_shell::ui_resources::UiPresentationResource>()?;
    let frame = presentation.form_engine_frame(entry.identity)?;
    let rect = |r: json_ui::RectOut| {
        [
            f64::from(frame.origin[0]) + r.x * f64::from(frame.scale),
            f64::from(frame.origin[1]) + r.y * f64::from(frame.scale),
            r.w * f64::from(frame.scale),
            r.h * f64::from(frame.scale),
        ]
    };
    Some(json!({
        "id": entry.form_id, "kind": format!("{:?}", entry.kind), "title": entry.title,
        "content": match &entry.model {
            protocol::ServerFormModel::TextMenu(form) => Some(form.content.to_string()),
            protocol::ServerFormModel::Modal(form) => Some(form.content.to_string()),
            _ => None,
        },
        "cancel_target": frame.cancel_target,
        "hits": frame.hits.iter().take(1024).map(|hit| json!({
            "key": hit.key, "name": hit.name, "kind": format!("{:?}", hit.kind),
            "index": hit.collection_index, "pressed": hit.pressed, "enabled": hit.enabled,
            "checked": hit.checked, "rect": rect(hit.rect), "clip": rect(hit.clip),
        })).collect::<Vec<_>>()
    }))
}

/// Publishes camera diagnostics only when the developer explicitly requests a state snapshot.
fn aim_assist(world: &World) -> Option<Value> {
    use client_presentation::aim_assist::{AimAssistFrame, ServerAimAssist};
    let state = world.get_resource::<ServerAimAssist>()?;
    let frame = world.get_resource::<AimAssistFrame>()?;
    Some(json!({
        "enabled": state.settings().is_some(),
        "semantic_skips": state.semantic_skips(),
        "skipped_queries": frame.skipped_queries,
        "visibility_queries": frame.visibility_queries,
        "target": frame.target.map(|target| json!({
            "kind": format!("{:?}", target.kind),
            "point": target.point.to_array(),
        })),
    }))
}

/// Reads capabilities and timing samples from the same cached surface generation.
fn reflex_status(status: render::ReflexStatusSnapshot) -> Value {
    let micros = |time: Duration| u64::try_from(time.as_micros()).unwrap_or(u64::MAX);
    json!({
        "status": status.reason,
        "available": status.available,
        "boost": status.boost,
        "markers": status.markers,
        "timings": status.timings,
        "focused_gameplay": status.focused_gameplay,
        "requested": status.requested.cli_name(),
        "effective": status.effective.cli_name(),
        "latency": status.latency.map(|sample| json!({
            "median_us": micros(sample.median),
            "p99_us": micros(sample.p99),
            "queue_median_us": micros(sample.queue_median),
            "samples": sample.samples,
        })),
    })
}

/// Reports the same rolling window as the HUD, leaving missing measurements null.
fn recent_performance(world: &World) -> Value {
    let Some(recent) = world
        .get_resource::<render_scene::RuntimeStageProfiler>()
        .and_then(render_scene::RuntimeStageProfiler::recent_performance)
    else {
        return Value::Null;
    };
    let ms = |time: Duration| time.as_secs_f64() * 1_000.0;
    json!({
        "average_fps": recent.frames.map(|frames| frames.average_fps),
        "one_percent_low_fps": recent.frames.map(|frames| frames.one_percent_low_fps),
        "frame_median_ms": recent.frames.map(|frames| ms(frames.times.median)),
        "frame_p99_ms": recent.frames.map(|frames| ms(frames.times.p99)),
        "main_median_ms": recent.main.map(|times| ms(times.median)),
        "render_median_ms": recent.render.map(|times| ms(times.median)),
        "gpu_median_ms": recent.gpu.map(|times| ms(times.median)),
        "slow_frames": recent.slow_frames.slow,
        "hitches": recent.slow_frames.hitches,
        "hard_hitches": recent.slow_frames.hard_hitches,
        "covered_s": recent.covered.as_secs_f64(),
    })
}

/// Copies the current stage-profile interval without draining logging or other readers.
fn frame_stats(world: &World) -> Value {
    let Some(samples) = world
        .get_resource::<render_scene::RuntimeStageProfiler>()
        .and_then(render_scene::RuntimeStageProfiler::stage_samples)
    else {
        return Value::Null;
    };
    let stages: serde_json::Map<String, Value> = render_scene::RuntimeStage::ALL
        .into_iter()
        .zip(samples)
        .filter(|(_, sample)| sample.count != 0)
        .map(|(stage, sample)| {
            let mut value = json!({"count": sample.count,
                "wall_ns": u64::try_from(sample.total.as_nanos()).unwrap_or(u64::MAX),
                "max_wall_ns": u64::try_from(sample.maximum.as_nanos()).unwrap_or(u64::MAX)});
            if sample.thread_cpu_count != 0 {
                value["thread_cpu_count"] = json!(sample.thread_cpu_count);
                value["thread_cpu_ns"] =
                    json!(u64::try_from(sample.thread_cpu_total.as_nanos()).unwrap_or(u64::MAX));
                value["max_thread_cpu_ns"] =
                    json!(u64::try_from(sample.thread_cpu_maximum.as_nanos()).unwrap_or(u64::MAX));
            }
            (stage.name().to_owned(), value)
        })
        .collect();
    json!({"interval": "since_stage_profile_drain", "scope": "overlapping", "stages": stages})
}

#[cfg(test)]
mod frame_stats_tests {
    use super::*;
    use render_scene::{RuntimeStage, RuntimeStageProfiler};

    #[test]
    fn reflex_snapshot_distinguishes_requested_mode_and_measured_latency() {
        let mut runtime = render::ReflexRuntime::default();
        runtime.request(render_api::ReflexPreference::OnBoost, true);
        let mut status = runtime.status(Instant::now());
        let pending = reflex_status(status);
        assert_eq!(pending["requested"], "on-boost");
        assert_eq!(pending["effective"], "off");
        assert_eq!(pending["available"], false);
        assert!(pending["latency"].is_null());
        status.available = true;
        status.effective = render_api::ReflexPreference::On;
        status.latency = Some(render::ReflexLatency {
            median: Duration::from_micros(4_567),
            p99: Duration::from_micros(7_890),
            queue_median: Duration::from_micros(321),
            samples: 42,
        });
        let measured = reflex_status(status);
        assert_eq!(measured["effective"], "on");
        assert_eq!(
            measured["latency"],
            json!({
                "median_us": 4567, "p99_us": 7890, "queue_median_us": 321, "samples": 42,
            })
        );
    }

    #[test]
    fn recent_performance_preserves_history_and_missing_gpu_times() {
        let mut world = World::new();
        assert!(recent_performance(&world).is_null());
        let profiler = RuntimeStageProfiler::for_gameplay(false, None);
        profiler.begin_frame(true, false);
        profiler.record(
            RuntimeStage::MainFrame,
            Instant::now(),
            Duration::from_micros(2_500),
        );
        profiler.begin_frame(true, false);
        world.insert_resource(profiler);
        let stats = recent_performance(&world);
        assert!(stats["average_fps"].is_number());
        assert_eq!(stats["main_median_ms"], 2.5);
        assert!(stats["gpu_median_ms"].is_null());
        assert_eq!(recent_performance(&world), stats);
    }

    /// Reading developer stats preserves the logging interval and omits unavailable clocks.
    #[test]
    fn frame_stats_include_optional_cpu_without_draining_samples() {
        for available in [false, true] {
            let mut world = World::new();
            let profiler = RuntimeStageProfiler::new(true).with_thread_cpu_clock(if available {
                || Some(Duration::ZERO)
            } else {
                || None
            });
            drop(profiler.time(RuntimeStage::WorldPoll));
            world.insert_resource(profiler.clone());
            let stats = frame_stats(&world);
            let sample = &stats["stages"]["world_poll"];
            assert_eq!(sample["count"], 1);
            assert!(sample.get("wall_ns").is_some());
            assert_eq!(sample.get("thread_cpu_ns").is_some(), available);
            if available {
                assert_eq!(sample["thread_cpu_ns"], 0);
                assert_eq!(sample["thread_cpu_count"], 1);
            }
            assert_eq!(frame_stats(&world), stats);
            assert_eq!(
                profiler
                    .take_snapshot_if_due(Duration::ZERO)
                    .unwrap()
                    .samples[RuntimeStage::WorldPoll as usize]
                    .count,
                1
            );
        }
    }
}

#[cfg(test)]
mod aim_forward_tests {
    use super::{LocalViewPose, aim_forward};
    use bevy::prelude::Vec3;
    use session_world::bedrock_camera_rotation;

    /// Checked against the camera rotation, so a flipped yaw or pitch sign fails.
    #[test]
    fn aim_forward_points_where_the_view_faces() {
        for (yaw, pitch) in [(0.0, 0.0), (90.0, 60.0), (215.0, -60.0)] {
            let view = LocalViewPose::new(Vec3::ZERO, bedrock_camera_rotation(yaw, pitch));
            let forward = Vec3::from_array(aim_forward(&view));
            assert!(
                forward.abs_diff_eq(view.rotation() * Vec3::NEG_Z, 1e-5),
                "{yaw} {pitch}: {forward}"
            );
        }
    }
}

#[cfg(test)]
mod visible_parts_tests {
    use super::visible_parts;

    #[test]
    fn a_part_is_visible_when_any_drawn_layer_leaves_it_shown() {
        let names: Vec<Box<str>> = ["body", "head", "tracer"].map(Into::into).into();
        let body: &[u32] = &[2];
        let tracer: &[u32] = &[0, 1];
        assert_eq!(visible_parts([body], &names), ["body", "head"]);
        assert_eq!(
            visible_parts([body, tracer], &names),
            ["body", "head", "tracer"]
        );
        assert!(visible_parts([], &names).is_empty());
    }
}

#[cfg(test)]
mod hud_snapshot_tests {
    use std::sync::Arc;

    use super::hud_snapshot;

    /// Titles are reported past their fade, but not past a clear, whose text
    /// only pack bindings still read.
    #[test]
    fn titles_are_reported_until_they_are_cleared() {
        let mut hud = ui::HudStore::default();
        hud.set_title(Arc::from("Round 1"), 1, 0);
        hud.set_subtitle(Arc::from("Fight"), 2, 0);
        hud.expire(60_000);
        assert!(hud.title().is_none());
        assert_eq!(hud_snapshot(&hud)["title"], "Round 1");
        assert_eq!(hud_snapshot(&hud)["subtitle"], "Fight");

        hud.clear_titles();
        assert_eq!(hud.title_text(), "Round 1");
        assert_eq!(hud_snapshot(&hud)["title"], "");
        assert_eq!(hud_snapshot(&hud)["subtitle"], "");
    }

    /// The action bar is reported until its title timing ends, then as null.
    #[test]
    fn the_action_bar_is_reported_until_it_fades() {
        let mut hud = ui::HudStore::default();
        assert!(hud_snapshot(&hud)["action_bar"].is_null());
        hud.set_actionbar(Arc::from("Place: Oak Planks"), 1, 0);
        hud.expire(4_999);
        assert_eq!(hud_snapshot(&hud)["action_bar"], "Place: Oak Planks");
        hud.expire(5_000);
        assert!(hud_snapshot(&hud)["action_bar"].is_null());
    }
}
