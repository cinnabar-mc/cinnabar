//! Item definition lookup prepared once for each immutable equipment catalog.
use super::*;
use std::{collections::HashMap, ops::Range};

/// Each item's run of definitions, by identifier. A catalog owns the index of its own bindings,
/// so replacing the catalog replaces the index.
#[derive(Clone, Debug)]
pub(super) struct ItemIndex(Arc<HashMap<Box<str>, Range<usize>>>);

impl ItemIndex {
    /// Indexes `bindings`, which admission has sorted by item.
    pub(super) fn new(bindings: &[EquipmentBinding]) -> Self {
        let mut items = HashMap::new();
        let mut start = 0;
        for run in bindings.chunk_by(|left, right| left.identifier == right.identifier) {
            let end = start + run.len();
            items.insert(run[0].identifier.clone(), start..end);
            start = end;
        }
        Self(Arc::new(items))
    }
}

impl RuntimeEquipmentCatalog {
    /// Positions of an item's definitions in [`Self::bindings`]; empty for an unknown item.
    #[must_use]
    pub fn binding_range(&self, identifier: &str) -> Range<usize> {
        self.items.0.get(identifier).cloned().unwrap_or_default()
    }

    #[must_use]
    pub fn binding(&self, identifier: &str) -> Option<&EquipmentBinding> {
        self.bindings_for(identifier).last()
    }

    /// Returns every owner-specific definition of an item in stable definition order.
    pub fn bindings_for(&self, identifier: &str) -> &[EquipmentBinding] {
        &self.bindings[self.binding_range(identifier)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A catalog of `(item, attachable)` definitions.
    fn catalog(definitions: &[(&str, Option<&str>)]) -> RuntimeEquipmentCatalog {
        let bindings = definitions
            .iter()
            .map(|(item, attachable)| {
                let mut binding = super::super::tests::sample().remove(0);
                binding.identifier = (*item).into();
                binding.attachable = attachable.map(Into::into);
                binding
            })
            .collect();
        RuntimeEquipmentCatalog::from_parts([1; 32], bindings, Vec::new()).unwrap()
    }

    /// The index must name exactly the definitions a scan of the bindings finds.
    #[test]
    fn indexed_definitions_match_a_scan_of_the_bindings() {
        let catalog = catalog(&[
            ("test:boots", None),
            ("test:armour", Some("test:armour.stand")),
            ("test:armour", None),
            ("test:armour", Some("test:armour.player")),
            ("test:arm", None),
        ]);
        for item in ["test:arm", "test:armour", "test:boots", "test:", "", "zzz"] {
            let scanned: Vec<_> = (0..catalog.bindings().len())
                .filter(|&index| catalog.bindings()[index].identifier.as_ref() == item)
                .collect();
            let indexed: Vec<_> = catalog.binding_range(item).collect();
            assert_eq!(indexed, scanned, "{item}");
            assert_eq!(catalog.bindings_for(item).len(), scanned.len(), "{item}");
        }
        assert_eq!(catalog.bindings_for("test:armour").len(), 3);
        assert!(catalog.binding("test:missing").is_none());
    }

    /// A reloaded pack's catalog must not answer with the replaced pack's positions.
    #[test]
    fn a_replacement_catalog_answers_from_its_own_bindings() {
        let mut current = catalog(&[("test:a", None), ("test:helmet", None)]);
        assert_eq!(current.binding_range("test:helmet"), 1..2);
        let retained = current.clone();
        current = catalog(&[("test:helmet", None)]);
        assert_eq!(current.binding_range("test:helmet"), 0..1);
        assert!(current.bindings_for("test:a").is_empty());
        assert_eq!(retained.binding_range("test:helmet"), 1..2);
    }

    /// Decoded catalogs build the same index as compiled ones.
    #[test]
    fn a_decoded_catalog_is_indexed() {
        let bytes =
            encode_equipment_catalog([1; 32], [2; 32], &super::super::tests::sample()).unwrap();
        let catalog = RuntimeEquipmentCatalog::decode(&bytes).unwrap();
        for (index, binding) in catalog.bindings().iter().enumerate() {
            assert_eq!(catalog.binding_range(&binding.identifier), index..index + 1);
        }
    }
}
