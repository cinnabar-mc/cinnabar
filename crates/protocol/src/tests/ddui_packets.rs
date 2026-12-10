use std::sync::Arc;

use bedrock_protocol_1_26_70::packets::{
    self, ClientboundDataDrivenUICloseScreen, ClientboundDataDrivenUIReload,
    ClientboundDataDrivenUIShowScreen, ClientboundDataStore, ServerboundDataDrivenScreenClosed,
    ServerboundDataStore,
};
use bedrock_protocol_1_26_70::types::{
    BedrockDDUI, BedrockDDUIDataStoreChangeTheNewVariableValue as VariableValue,
    BedrockDDUIDataStoreUpdate, BedrockDDUIDataStoreUpdateData,
};
use bedrock_protocol_1_26_70::wire;
use protocol::ddui::{
    DataDrivenScreenCloseReason, DataDrivenUiEvent, DataPrimitive, DataStores, DataValue,
    ShowDataDrivenScreen, StoreApply, data_driven_screen_closed_packet, data_store_update_packet,
};
use protocol::{UiEvent, WorldEvent, decode_batch, into_world_event};

fn ddui<P>(packet: P) -> DataDrivenUiEvent
where
    packets::Packet: From<P>,
{
    match into_world_event(protocol::Packet::new(packet), 0) {
        Ok(Some(WorldEvent::Ui(UiEvent::DataDrivenUi(event)))) => event,
        other => panic!("expected a DDUI event, got {other:?}"),
    }
}

/// Re-decodes an outgoing packet through the codec, as the server would read it.
fn sent(packet: &protocol::Packet) -> packets::Packet {
    let mut packets = decode_batch(protocol::encode(packet).unwrap()).unwrap();
    assert_eq!(packets.len(), 1);
    *packets.pop().unwrap().data
}

const FORM: &str = "minecraft.custom_form_data_7";

fn define(path: &str, value: VariableValue) -> BedrockDDUI {
    BedrockDDUI::DataStoreChange {
        variable_name: format!("{FORM}.{path}").into(),
        update_count: wire::U32LE(1),
        the_new_variable_value: value,
    }
}

fn server_update(path: &str, data: BedrockDDUIDataStoreUpdateData, count: u32) -> BedrockDDUI {
    BedrockDDUI::DataStoreUpdate(BedrockDDUIDataStoreUpdate {
        variable_name: format!("{FORM}.{path}").into(),
        data,
        update_count: wire::U32LE(count),
    })
}

fn apply_all(stores: &mut DataStores, packet: ClientboundDataStore) -> Vec<StoreApply> {
    let DataDrivenUiEvent::Store(changes) = ddui(packet) else {
        panic!("expected store changes");
    };
    changes
        .into_iter()
        .map(|change| stores.apply(change))
        .collect()
}

#[test]
fn screen_packets_normalize_to_show_close_and_reload() {
    assert_eq!(
        ddui(ClientboundDataDrivenUIShowScreen {
            screen_id: "minecraft:custom_form".into(),
            form_id: wire::U32LE(3),
            data_instance_id: Some(wire::U32LE(4_271_100_270)),
        }),
        DataDrivenUiEvent::Show(ShowDataDrivenScreen {
            screen_id: Arc::from("minecraft:custom_form"),
            form_id: 3,
            data_instance_id: Some(4_271_100_270),
        })
    );
    assert_eq!(
        ddui(ClientboundDataDrivenUICloseScreen { form_id: None }),
        DataDrivenUiEvent::Close { form_id: None }
    );
    assert_eq!(
        ddui(ClientboundDataDrivenUICloseScreen {
            form_id: Some(wire::U32LE(3)),
        }),
        DataDrivenUiEvent::Close { form_id: Some(3) }
    );
    assert_eq!(
        ddui(ClientboundDataDrivenUIReload {}),
        DataDrivenUiEvent::Reload
    );
}

#[test]
fn store_updates_track_each_variable_and_remove_only_its_value() {
    let mut stores = DataStores::default();
    let title = "title";
    let label = "layout[0].text";
    let outcomes = apply_all(
        &mut stores,
        ClientboundDataStore {
            updates: vec![
                server_update(title, BedrockDDUIDataStoreUpdateData::Bool(false), 1),
                define(title, VariableValue::String("Form".into())),
                define(label, VariableValue::String("Before".into())),
                server_update(
                    label,
                    BedrockDDUIDataStoreUpdateData::String("After".into()),
                    2,
                ),
                server_update(
                    label,
                    BedrockDDUIDataStoreUpdateData::String("Stale".into()),
                    1,
                ),
                BedrockDDUI::DataStoreRemoval {
                    variable_name: format!("{FORM}.{title}").into(),
                },
            ],
        },
    );
    assert_eq!(
        outcomes,
        [
            StoreApply::UnknownProperty,
            StoreApply::Applied,
            StoreApply::Applied,
            StoreApply::Applied,
            StoreApply::StaleVariable,
            StoreApply::Applied,
        ]
    );
    let property = stores.property("minecraft", "custom_form_data_7").unwrap();
    assert_eq!(
        property.at_path(label).and_then(DataValue::as_str),
        Some("After")
    );
    assert_eq!(property.at_path(title), None);
}

#[test]
fn client_writes_send_the_qualified_variable_and_the_next_counter() {
    let mut stores = DataStores::default();
    let path = "layout[1].value";
    apply_all(
        &mut stores,
        ClientboundDataStore {
            updates: vec![define(path, VariableValue::Double(wire::F64LE(4.0)))],
        },
    );
    let update = stores
        .write(
            "minecraft",
            "custom_form_data_7",
            path,
            DataPrimitive::Number(6.0),
        )
        .unwrap();
    let packets::Packet::ServerboundDataStore(ServerboundDataStore { update }) =
        sent(&data_store_update_packet(&update))
    else {
        panic!("expected ServerboundDataStore");
    };
    assert_eq!(update.variable_name, format!("{FORM}.{path}").as_str());
    assert_eq!(
        update.data,
        BedrockDDUIDataStoreUpdateData::Double(wire::F64LE(6.0))
    );
    assert_eq!(update.update_count, wire::U32LE(2));
}

#[test]
fn dotted_and_bracketed_indices_share_one_variable_counter() {
    let mut stores = DataStores::default();
    let outcomes = apply_all(
        &mut stores,
        ClientboundDataStore {
            updates: vec![
                define("layout.0.toggled", VariableValue::Bool(false)),
                server_update(
                    "layout[0].toggled",
                    BedrockDDUIDataStoreUpdateData::Bool(true),
                    2,
                ),
            ],
        },
    );
    assert_eq!(outcomes, [StoreApply::Applied, StoreApply::Applied]);
    let update = stores
        .write(
            "minecraft",
            "custom_form_data_7",
            "layout[0].toggled",
            DataPrimitive::Bool(false),
        )
        .unwrap();
    assert_eq!(update.update_count, 3);
    let removal = apply_all(
        &mut stores,
        ClientboundDataStore {
            updates: vec![BedrockDDUI::DataStoreRemoval {
                variable_name: format!("{FORM}.layout[0].toggled").into(),
            }],
        },
    );
    assert_eq!(removal, [StoreApply::Applied]);
    assert_eq!(stores.property("minecraft", "custom_form_data_7"), None);
}

#[test]
fn closed_packets_carry_the_form_and_its_reason_name() {
    for (reason, name) in [
        (
            DataDrivenScreenCloseReason::ProgrammaticClose,
            "programmaticclose",
        ),
        (
            DataDrivenScreenCloseReason::ProgrammaticCloseAll,
            "programmaticcloseall",
        ),
        (
            DataDrivenScreenCloseReason::ClientCanceled,
            "clientcanceled",
        ),
        (DataDrivenScreenCloseReason::UserBusy, "userbusy"),
        (DataDrivenScreenCloseReason::InvalidForm, "invalidform"),
    ] {
        let packets::Packet::ServerboundDataDrivenScreenClosed(ServerboundDataDrivenScreenClosed {
            form_id,
            close_reason,
        }) = sent(&data_driven_screen_closed_packet(9, reason))
        else {
            panic!("expected ServerboundDataDrivenScreenClosed");
        };
        assert_eq!(form_id, wire::U32LE(9));
        assert_eq!(close_reason, name);
    }
}

#[test]
fn script_forms_read_their_controls_in_layout_order() {
    use protocol::ddui::{ControlKind, CustomFormView, MessageBoxView, ScreenText};
    use protocol::test_support::ddui::{custom_form_property, message_box_property};

    let mut property = custom_form_property();
    property
        .set_path("layout[7].visible", DataPrimitive::Bool(false))
        .unwrap();
    let form = CustomFormView::read(&property).unwrap();
    assert_eq!(form.title, Some(ScreenText::Plain("Data-Driven Test")));
    assert!(form.close_button.is_some());
    let indices: Vec<_> = form.controls.iter().map(|control| control.index).collect();
    assert_eq!(
        indices,
        [0, 1, 2, 3, 4, 5, 6, 8, 9, 10],
        "the hidden spacer is skipped"
    );
    let ControlKind::Dropdown { items, value, .. } = &form.controls[5].kind else {
        panic!("expected the dropdown");
    };
    assert_eq!(*value, 1.0);
    let labels: Vec<_> = items.iter().map(|item| item.label).collect();
    assert_eq!(
        labels,
        [
            Some(ScreenText::Plain("First")),
            Some(ScreenText::Plain("Second")),
            Some(ScreenText::Plain("Third")),
        ]
    );
    assert_eq!(form.controls[5].path("value"), "layout[5].value");
    let ControlKind::Label(Some(raw @ ScreenText::RawMessage(_))) = form.controls[7].kind else {
        panic!("expected the raw message label");
    };
    assert_eq!(raw.source(), r#"{"rawtext":[{"text":"Raw message text"}]}"#);
    let ControlKind::Button(button) = form.controls[9].kind else {
        panic!("expected the disabled button");
    };
    assert!(button.disabled);

    assert!(CustomFormView::read(&DataValue::None).is_none());
    let message_property = message_box_property();
    let message = MessageBoxView::read(&message_property).unwrap();
    assert_eq!(message.body, Some(ScreenText::Plain("Message body text")));
    assert!(message.button2.is_some());
}

#[test]
fn sparse_layouts_read_only_their_stored_entries() {
    use protocol::ddui::{ControlKind, CustomFormView};
    use std::collections::BTreeMap;

    let entry = |kind: &str, text: &str| {
        DataValue::Map(BTreeMap::from([
            (Arc::from(format!("{kind}_visible")), DataValue::Bool(true)),
            (Arc::from("visible"), DataValue::Bool(true)),
            (Arc::from("text"), DataValue::String(text.into())),
        ]))
    };
    // A length far beyond the stored entries must not be walked index by index.
    let layout = DataValue::Map(BTreeMap::from([
        (Arc::from("length"), DataValue::Int(1 << 40)),
        (Arc::from("3"), entry("label", "third")),
        (Arc::from("1000000000"), entry("header", "far")),
        (Arc::from("03"), entry("label", "not an index")),
    ]));
    let property = DataValue::Map(BTreeMap::from([(Arc::from("layout"), layout)]));
    let form = CustomFormView::read(&property).unwrap();
    let read: Vec<_> = form
        .controls
        .iter()
        .map(|control| {
            (
                control.index,
                matches!(control.kind, ControlKind::Header(_)),
            )
        })
        .collect();
    assert_eq!(read, [(3, false), (1_000_000_000, true)]);
}
