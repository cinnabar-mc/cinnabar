use std::path::Path;

use crate::{
    ArchitectureError,
    policy::{DocBudget, Policy},
    read,
};

/// Requires every budgeted document to exist and stay within its byte cap.
pub(super) fn check_doc_budgets(
    root: &Path,
    policy: &Policy,
    diagnostics: &mut Vec<String>,
) -> Result<(), ArchitectureError> {
    for budget in &policy.doc_budgets {
        let DocBudget {
            path,
            max_bytes,
            synced_block,
        } = budget;
        let document = root.join(path);
        if !document.is_file() {
            diagnostics.push(format!("{path}: budgeted document is missing"));
            continue;
        }
        let bytes = counted_bytes(&read(&document)?, synced_block.as_deref());
        if bytes > *max_bytes {
            diagnostics.push(format!(
                "{path}: {bytes} bytes exceeds its {max_bytes}-byte budget; shorten the document instead of raising the budget"
            ));
        }
    }
    Ok(())
}

/// Bytes as Git stores them, without CRLF checkout bytes or the block another repository owns.
/// A block without both markers is counted.
fn counted_bytes(text: &str, synced_block: Option<&str>) -> usize {
    let stored = |text: &str| text.bytes().filter(|byte| *byte != b'\r').count();
    let synced = synced_block
        .and_then(|name| {
            let (_, rest) = text.split_once(&format!("<!-- {name}:start -->"))?;
            let (block, _) = rest.split_once(&format!("<!-- {name}:end -->"))?;
            Some(stored(block))
        })
        .unwrap_or(0);
    stored(text) - synced
}
