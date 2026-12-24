//! Answers reach the server in the graphical client's encoding, for the open form only.

use super::*;
use crate::{
    interact::tests::Rig,
    items::tests::holding,
    messages::Messages,
    session::{Session, apply},
};
use developer_control::protocol::Command;
use protocol::{
    ChangeDimensionEvent, UiEvent, WorldEvent, encode, into_world_event,
    test_support::packets::modal_form_request_packet,
};

const MENU: &str =
    r#"{"type":"form","title":"Kits","content":"Pick one","buttons":[{"text":"A"},{"text":"B"}]}"#;
const DIALOG: &str =
    r#"{"type":"modal","title":"Sure?","content":"","button1":"Yes","button2":"No"}"#;
const CUSTOM: &str = r#"{"type":"custom_form","title":"Setup","content":[
    {"type":"label","text":"Hello"},
    {"type":"toggle","text":"On","default":true},
    {"type":"slider","text":"Size","min":0,"max":1,"step":0.1,"default":0.5},
    {"type":"step_slider","text":"Step","steps":["Low","High"]},
    {"type":"dropdown","text":"Color","options":["Red","Blue"],"default":1},
    {"type":"input","text":"Name","default":"Steve"}
]}"#;

/// The form event `json` decodes to off the wire.
fn form(form_id: u32, json: &str) -> FormRequestEvent {
    let packet = modal_form_request_packet(form_id, json);
    match into_world_event(packet, 0) {
        Ok(Some(WorldEvent::Ui(UiEvent::Form(form)))) => form,
        other => panic!("not a form: {other:?}"),
    }
}

/// A form store showing `json` as form 7.
fn open(json: &str) -> Forms {
    let mut forms = Forms::default();
    forms.receive(form(7, json), false);
    forms
}

/// The bytes `answer` sends to form 7, checking that it closes the form.
fn answered(json: &str, answer: FormAnswer) -> Result<Vec<u8>> {
    let mut forms = open(json);
    let mut sent = None;
    forms.respond(7, &answer, |packet| {
        sent = Some(packet);
        Ok(())
    })?;
    assert!(!forms.is_open());
    Ok(encode(&sent.expect("one packet"))?.to_vec())
}

/// The frame of a response carrying `body` as form 7's JSON, which ends with a line break.
fn submitted_frame(body: &str) -> Vec<u8> {
    let payload = 5 + body.len() + 1;
    assert!(payload < 0x80, "both lengths take one byte");
    let mut frame = vec![0xfe, payload as u8, 101, 7, 1, body.len() as u8 + 1];
    frame.extend_from_slice(body.as_bytes());
    frame.extend_from_slice(b"\n\0");
    frame
}

#[test]
fn each_answer_uses_its_form_familys_wire_shape() -> Result<()> {
    let button = |index| FormAnswer::Button { index };
    assert_eq!(answered(MENU, button(1))?, submitted_frame("1"));
    for accept in [true, false] {
        assert_eq!(
            answered(DIALOG, FormAnswer::Confirm { accept })?,
            submitted_frame(&accept.to_string())
        );
    }
    let closed = [0xfe, 5, 101, 7, 0, 1, 0];
    for form in [MENU, DIALOG, CUSTOM, r#"{"type":"new_family"}"#] {
        assert_eq!(answered(form, FormAnswer::Close)?, closed, "{form}");
    }
    Ok(())
}

/// Untouched controls submit the server's values, and edits submit what the control would.
#[test]
fn custom_answers_keep_defaults_and_element_order() -> Result<()> {
    let submit = |values| answered(CUSTOM, FormAnswer::Submit { values });
    assert_eq!(
        submit(vec![Value::Null; 6])?,
        submitted_frame(r#"[null,true,0.5,0,1,"Steve"]"#)
    );
    let edited = vec![
        Value::Null,
        json!(false),
        json!(0.3),
        json!(1),
        json!(0),
        json!("A \"B\""),
    ];
    // Sliders compute in single precision, so 0.3 is not sent as typed.
    let body = format!(r#"[null,false,{},1,0,"A \"B\""]"#, f64::from(0.3_f32));
    assert_eq!(submit(edited)?, submitted_frame(&body));
    Ok(())
}

#[test]
fn a_multiselect_submits_each_choice_once_in_option_order() -> Result<()> {
    let form = r#"{"type":"custom_form","title":"","content":[
        {"type":"multiselect","text":"","options":["A","B","C"]}]}"#;
    let values = vec![json!([2, 0, 2])];
    assert_eq!(
        answered(form, FormAnswer::Submit { values })?,
        submitted_frame("[[0,2]]")
    );
    Ok(())
}

/// An answer the graphical client could not give is refused, and the form stays open.
#[test]
fn impossible_answers_leave_the_form_open() {
    let edit = |index: usize, value| {
        let mut values = vec![Value::Null; 6];
        values[index] = value;
        FormAnswer::Submit { values }
    };
    let locked = r#"{"type":"custom_form","title":"","content":[
        {"type":"toggle","text":"","control_locked":"ingame"}]}"#;
    let toggled = FormAnswer::Submit {
        values: vec![json!(true)],
    };
    for (json, answer) in [
        (MENU, FormAnswer::Button { index: 2 }),
        (MENU, FormAnswer::Confirm { accept: true }),
        (DIALOG, FormAnswer::Button { index: 0 }),
        (CUSTOM, FormAnswer::Submit { values: Vec::new() }),
        (CUSTOM, edit(0, json!("label"))),
        (CUSTOM, edit(1, json!(1))),
        (CUSTOM, edit(2, json!(0.25))),
        (CUSTOM, edit(2, json!(2))),
        (CUSTOM, edit(3, json!(2))),
        (CUSTOM, edit(4, json!(-1))),
        (CUSTOM, edit(5, json!(5))),
        (locked, toggled),
    ] {
        let mut forms = open(json);
        let refused = forms.respond(7, &answer, |_| panic!("sent {answer:?}"));
        assert!(refused.is_err(), "{answer:?}");
        assert!(forms.is_open());
    }
}

/// An answer meant for an earlier form must not reach the one that took its place.
#[test]
fn a_stale_form_id_answers_nothing() -> Result<()> {
    let mut forms = open(MENU);
    let close = |forms: &mut Forms, id| forms.respond(id, &FormAnswer::Close, |_| Ok(()));
    close(&mut forms, 7)?;
    assert!(close(&mut forms, 7).is_err(), "already closed");
    forms.receive(form(8, DIALOG), false);
    assert!(close(&mut forms, 7).is_err());
    assert_eq!(forms.report()["id"], 8);
    close(&mut forms, 8)
}

/// A full queue must neither lose an answer nor a busy reply.
#[test]
fn a_full_queue_keeps_the_form_and_its_owed_replies() -> Result<()> {
    let mut forms = open(MENU);
    let full = |packet| Err(PacketSendError::Full(packet));
    assert!(forms.respond(7, &FormAnswer::Close, full).is_err());
    assert!(forms.is_open());
    forms.receive(form(8, MENU), false);
    forms.flush(full)?;
    let mut sent = Vec::new();
    for _ in 0..2 {
        forms.flush(|packet| {
            sent.push(packet);
            Ok(())
        })?;
    }
    assert_eq!(sent, [modal_form_busy_response(8)]);
    assert_eq!(forms.report()["id"], 7);
    Ok(())
}

#[test]
fn the_open_form_is_found_by_title_or_content() {
    assert_eq!(Forms::default().find(""), None);
    let forms = open(MENU);
    for matches in ["", "Kits", "Pick one"] {
        assert_eq!(forms.find(matches).expect(matches)["id"], 7);
    }
    assert_eq!(forms.find("Shop"), None);
}

/// Through a session: a form owns the screen, a second one is answered busy, and an answer or
/// a dimension change clears it from `state`.
#[test]
fn a_session_shows_answers_and_drops_forms() -> Result<()> {
    let mut rig = Rig::new(holding(3))?;
    let mut messages = Messages::default();
    let mut receive = |rig: &mut Rig, event| {
        rig.terrain.motion.sequence += 1;
        apply(&mut rig.terrain, &mut messages, event, &rig.physics)
    };
    let request = |id| WorldEvent::Ui(UiEvent::Form(form(id, MENU)));
    receive(&mut rig, request(7))?;
    receive(&mut rig, request(8))?;
    let sent = rig.step(1)?;
    assert_eq!(
        sent.iter()
            .filter(|packet| **packet == modal_form_busy_response(8))
            .count(),
        1
    );
    receive(
        &mut rig,
        WorldEvent::ChangeDimension(ChangeDimensionEvent {
            dimension: 1,
            position: [8.5, 64., 8.5],
            ..Default::default()
        }),
    )?;
    assert!(!rig.terrain.forms.is_open());
    receive(&mut rig, request(9))?;

    let Rig {
        terrain,
        physics,
        net,
        mut sent,
    } = rig;
    let mut session = Session::fixture(net, terrain);
    let physics = Some(&physics);
    let state = session.state(physics);
    assert_eq!(state["form"]["id"], 9);
    assert_eq!(state["screens"], json!(["ServerForm"]));
    assert!(session.command(Command::InventoryOpen, physics).is_err());
    sent.drain();
    let respond = |form_id| Command::FormRespond {
        form_id,
        answer: FormAnswer::Button { index: 0 },
    };
    assert!(session.command(respond(7), physics).is_err());
    session.command(respond(9), physics)?;
    let selected = ModalFormResponseSelection::ButtonIndex(0);
    assert_eq!(sent.drain(), [modal_form_submit_response(9, selected)]);
    let state = session.state(physics);
    assert_eq!(state["form"], Value::Null);
    assert_eq!(state["screens"], json!(["Gameplay"]));
    Ok(())
}
