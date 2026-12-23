//! A pack reload keeps what bindings latched only in controls the new packs declare as before.

use std::sync::Arc;

use json_ui::{
    BindState, Catalog, Context, DataSource, EmptyLibrary, ResolvedControl, Scalar,
    bind_incremental,
};

/// A gate `#shown` opens over a label taking `source` once and inheriting `tint`.
fn root(source: &str, tint: &str) -> Arc<ResolvedControl> {
    let mut catalog = Catalog::default();
    catalog.overlay_text(
        "ui/reload.json",
        &serde_json::json!({"namespace":"reload","root":{"type":"panel","controls":[
            {"gate":{"type":"panel","property_bag_for_children":{"#tint":tint},
                "bindings":[{"binding_name":"#shown","binding_name_override":"#visible"}],
                "controls":[{"label":{"type":"label","text":"#text","bindings":[
                    {"binding_name":source,"binding_name_override":"#text",
                        "binding_condition":"once"}
                ]}}]}}
        ]}})
        .to_string(),
    );
    Arc::new(
        json_ui::resolve(&catalog, "reload.root", &Context::empty())
            .control
            .unwrap(),
    )
}

/// The label's text and inherited tint after one refresh; `None` while the gate hides it.
fn label(
    root: &Arc<ResolvedControl>,
    state: &mut BindState,
    shown: bool,
    text: &str,
) -> Option<[String; 2]> {
    let mut data = DataSource::new();
    data.set_global("#shown", Scalar::Bool(shown));
    for name in ["#value", "#renamed"] {
        data.set_global(name, Scalar::Text(text.into()));
    }
    let bound = bind_incremental(root, &Arc::new(data), &EmptyLibrary, state);
    let label = bound.child("gate")?.child("label")?;
    Some(["text", "#tint"].map(|name| label.properties[name].as_str().unwrap().to_owned()))
}

#[test]
fn reloading_packs_keeps_memory_only_for_unchanged_declarations() {
    for hidden in [false, true] {
        for (source, tint, expected) in [
            ("#value", "red", "first"),
            ("#renamed", "red", "later"),
            ("#value", "blue", "later"),
        ] {
            let step = format!("{source} {tint}, hidden {hidden}");
            let shown = |text: &str| Some([text.to_owned(), tint.to_owned()]);
            let mut state = BindState::new();
            let before = root("#value", "red");
            label(&before, &mut state, true, "first");
            if hidden {
                assert_eq!(label(&before, &mut state, false, "first"), None, "{step}");
            }
            state.reload();
            let after = root(source, tint);
            if hidden {
                assert_eq!(label(&after, &mut state, false, "later"), None, "{step}");
            }
            for text in ["later", "last"] {
                assert_eq!(
                    label(&after, &mut state, true, text),
                    shown(expected),
                    "{step}"
                );
            }
        }
    }
}
