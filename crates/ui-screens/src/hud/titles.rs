use json_ui::Catalog;

const TITLE: &str = "hud_title_text";
const ACTIONBAR: &str = "hud_actionbar_text";

pub(super) fn authored(catalog: &Catalog, files: &[(String, Vec<u8>)]) -> bool {
    authors(catalog, files, TITLE)
}

/// Server title patches inherit vanilla sizing rather than the built-in HUD's scale.
pub(super) fn restore(catalog: &mut Catalog, base: &Catalog) {
    restore_control(catalog, base, TITLE);
}

pub(super) fn actionbar_authored(catalog: &Catalog, files: &[(String, Vec<u8>)]) -> bool {
    authors(catalog, files, ACTIONBAR)
}

/// Server action bar patches inherit vanilla's message inside its background; the built-in
/// HUD's is a bare label.
pub(super) fn restore_actionbar(catalog: &mut Catalog, base: &Catalog) {
    restore_control(catalog, base, ACTIONBAR);
}

/// Whether `files` patch the HUD's `name` control or anything inside it.
fn authors(catalog: &Catalog, files: &[(String, Vec<u8>)], name: &str) -> bool {
    catalog
        .overlay_controls(
            files
                .iter()
                .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
        )
        .iter()
        .any(|control| control.namespace == "hud" && control.name.split('/').next() == Some(name))
}

fn restore_control(catalog: &mut Catalog, base: &Catalog, name: &str) {
    if let Some(control) = base.lookup("hud", name) {
        catalog.insert(control.clone());
    }
}
