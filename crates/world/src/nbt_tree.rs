//! Owned NetworkLittleEndian NBT tree for readers that need field values, not just bytes.

use std::collections::BTreeMap;

use super::{BlockEntityNbt, COMPOUND_TAG, MAX_NBT_DEPTH, Reader, ScanState, root_extent};

/// One decoded NBT value.
#[derive(Debug, Clone, PartialEq)]
pub enum NbtValue {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<u8>),
    String(Box<str>),
    List(Vec<NbtValue>),
    Compound(NbtCompound),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

/// A compound with typed, lenient accessors: a missing or wrongly typed key reads as `None`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NbtCompound(BTreeMap<Box<str>, NbtValue>);

impl NbtCompound {
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&NbtValue> {
        self.0.get(key)
    }

    /// Any integral tag widened to `i64`.
    #[must_use]
    pub fn integer(&self, key: &str) -> Option<i64> {
        match self.get(key)? {
            NbtValue::Byte(value) => Some(i64::from(*value)),
            NbtValue::Short(value) => Some(i64::from(*value)),
            NbtValue::Int(value) => Some(i64::from(*value)),
            NbtValue::Long(value) => Some(*value),
            _ => None,
        }
    }

    #[must_use]
    pub fn boolean(&self, key: &str) -> Option<bool> {
        self.integer(key).map(|value| value != 0)
    }

    #[must_use]
    pub fn float(&self, key: &str) -> Option<f32> {
        match self.get(key)? {
            NbtValue::Float(value) => Some(*value),
            NbtValue::Double(value) => Some(*value as f32),
            other => match other {
                NbtValue::Byte(_) | NbtValue::Short(_) | NbtValue::Int(_) | NbtValue::Long(_) => {
                    self.integer(key).map(|value| value as f32)
                }
                _ => None,
            },
        }
    }

    #[must_use]
    pub fn string(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            NbtValue::String(value) => Some(value),
            _ => None,
        }
    }

    #[must_use]
    pub fn compound(&self, key: &str) -> Option<&Self> {
        match self.get(key)? {
            NbtValue::Compound(value) => Some(value),
            _ => None,
        }
    }

    #[must_use]
    pub fn list(&self, key: &str) -> Option<&[NbtValue]> {
        match self.get(key)? {
            NbtValue::List(value) => Some(value),
            _ => None,
        }
    }

    /// Sets `key`, replacing any existing value.
    pub fn insert(&mut self, key: impl Into<Box<str>>, value: NbtValue) {
        self.0.insert(key.into(), value);
    }

    /// Encodes a root, rejecting mixed list tags or excessive nesting.
    pub fn encode_root(&self) -> Result<Vec<u8>, &'static str> {
        let mut out = vec![10];
        write_string(&mut out, "");
        self.write_payload(&mut out, 1)?;
        Ok(out)
    }

    /// Checks nested values as they are emitted into the private root buffer.
    fn write_payload(&self, out: &mut Vec<u8>, depth: usize) -> Result<(), &'static str> {
        for (name, value) in &self.0 {
            out.push(value.tag());
            write_string(out, name);
            value.write_payload(out, depth)?;
        }
        out.push(0);
        Ok(())
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &NbtValue)> {
        self.0.iter().map(|(key, value)| (key.as_ref(), value))
    }
}

impl NbtValue {
    const fn tag(&self) -> u8 {
        match self {
            Self::Byte(_) => 1,
            Self::Short(_) => 2,
            Self::Int(_) => 3,
            Self::Long(_) => 4,
            Self::Float(_) => 5,
            Self::Double(_) => 6,
            Self::ByteArray(_) => 7,
            Self::String(_) => 8,
            Self::List(_) => 9,
            Self::Compound(_) => 10,
            Self::IntArray(_) => 11,
            Self::LongArray(_) => 12,
        }
    }

    /// Rejects unrepresentable containers before descending into their children.
    fn write_payload(&self, out: &mut Vec<u8>, depth: usize) -> Result<(), &'static str> {
        if matches!(self, Self::List(_) | Self::Compound(_)) && depth >= MAX_NBT_DEPTH {
            return Err("NBT encoding exceeds its depth bound");
        }
        match self {
            Self::Byte(value) => out.push(*value as u8),
            Self::Short(value) => out.extend_from_slice(&value.to_le_bytes()),
            Self::Int(value) => write_var_u64(out, zigzag32(*value)),
            Self::Long(value) => write_var_u64(out, zigzag64(*value)),
            Self::Float(value) => out.extend_from_slice(&value.to_le_bytes()),
            Self::Double(value) => out.extend_from_slice(&value.to_le_bytes()),
            Self::ByteArray(bytes) => {
                write_var_u64(out, zigzag32(bytes.len() as i32));
                out.extend_from_slice(bytes);
            }
            Self::String(text) => write_string(out, text),
            Self::List(items) => {
                let tag = items.first().map_or(0, Self::tag);
                out.push(tag);
                write_var_u64(out, zigzag32(items.len() as i32));
                for item in items {
                    if item.tag() != tag {
                        return Err("NBT list elements have different tag types");
                    }
                    item.write_payload(out, depth + 1)?;
                }
            }
            Self::Compound(compound) => compound.write_payload(out, depth + 1)?,
            Self::IntArray(items) => {
                write_var_u64(out, zigzag32(items.len() as i32));
                for item in items {
                    write_var_u64(out, zigzag32(*item));
                }
            }
            Self::LongArray(items) => {
                write_var_u64(out, zigzag32(items.len() as i32));
                for item in items {
                    write_var_u64(out, zigzag64(*item));
                }
            }
        }
        Ok(())
    }
}

fn zigzag32(value: i32) -> u64 {
    u64::from(((value << 1) ^ (value >> 31)) as u32)
}

fn zigzag64(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

fn write_var_u64(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn write_string(out: &mut Vec<u8>, text: &str) {
    write_var_u64(out, text.len() as u64);
    out.extend_from_slice(text.as_bytes());
}

impl BlockEntityNbt {
    /// The record of a block entity the client creates for a block it sets, before the
    /// server sends the entity's data: only its `id` and `x`, `y`, `z` position.
    #[must_use]
    pub fn client_created(id: &str, position: [i32; 3]) -> Self {
        let mut root = NbtCompound::default();
        root.insert("id", NbtValue::String(id.into()));
        for (name, value) in ["x", "y", "z"].into_iter().zip(position) {
            root.insert(name, NbtValue::Int(value));
        }
        let bytes = root
            .encode_root()
            .expect("a flat compound of scalars always encodes");
        Self::decode_prefix(&bytes)
            .expect("an encoded id and position decode as a block entity")
            .0
    }

    /// Returns a shared parsed snapshot, refreshed automatically with each new source.
    #[must_use]
    pub fn parsed(&self) -> Option<std::sync::Arc<NbtCompound>> {
        self.parsed
            .get_or_init(|| self.parse().map(std::sync::Arc::new))
            .clone()
    }

    /// Decodes the retained root compound; `None` when the bytes do not parse.
    #[must_use]
    pub fn parse(&self) -> Option<NbtCompound> {
        NbtCompound::read_root_prefix(self.bytes()).0
    }
}

impl NbtCompound {
    /// A non-compound consumes one byte. Every other unusable root consumes its own extent, so
    /// subsequent entries stay aligned.
    pub(crate) fn read_root_prefix(input: &[u8]) -> (Option<Self>, usize) {
        if input.first() != Some(&COMPOUND_TAG) {
            return (None, input.len().min(1));
        }
        let mut cursor = Cursor {
            reader: Reader::new(input),
            state: ScanState::default(),
            invalid_root: false,
        };
        let Some(root) = cursor.root() else {
            return (None, root_extent(input));
        };
        (
            (!cursor.invalid_root).then_some(root),
            cursor.reader.position(),
        )
    }
}

struct Cursor<'a> {
    reader: Reader<'a>,
    state: ScanState,
    invalid_root: bool,
}

impl Cursor<'_> {
    /// Reads a named root under the same bounds as the block-entity scanner.
    fn root(&mut self) -> Option<NbtCompound> {
        self.reader.read_u8("root tag").ok()?;
        self.reader.read_string("root name").ok()?;
        self.state.visit_tag().ok()?;
        self.compound(0)
    }

    /// Limits the number of decoded values before reserving their storage.
    fn length(&mut self) -> Option<usize> {
        let length = self.reader.read_collection_length("array or list").ok()?;
        self.reader
            .check_collection_limit(length, 1, "elements")
            .ok()?;
        Some(length)
    }

    /// Keeps the scanner's root-field rules without constructing a temporary block entity.
    fn compound(&mut self, depth: usize) -> Option<NbtCompound> {
        let depth = self.state.enter_container(depth).ok()?;
        let mut entries = BTreeMap::new();
        let mut axes = 0;
        loop {
            let tag = self.reader.read_u8("compound tag").ok()?;
            if tag == 0 {
                self.invalid_root |= axes != 0 && axes != 3;
                return Some(NbtCompound(entries));
            }
            let name = self.reader.read_string("tag name").ok()?;
            if depth == 1 {
                match name {
                    "id" => self.invalid_root |= tag != 8 || entries.contains_key(name),
                    "x" | "y" | "z" => {
                        self.invalid_root |= tag != 3 || entries.contains_key(name);
                        axes += 1;
                    }
                    _ => {}
                }
            }
            entries.insert(name.into(), self.value(tag, depth)?);
        }
    }

    /// Builds each tree value during the bounded wire read.
    fn value(&mut self, tag: u8, depth: usize) -> Option<NbtValue> {
        self.state.visit_tag().ok()?;
        Some(match tag {
            1 => NbtValue::Byte(self.reader.read_u8("byte").ok()? as i8),
            2 => NbtValue::Short(i16::from_le_bytes(
                self.reader.read_exact(2, "short").ok()?.try_into().ok()?,
            )),
            3 => NbtValue::Int(self.reader.read_zigzag_i32("int").ok()?),
            4 => NbtValue::Long(self.reader.read_zigzag_i64("long").ok()?),
            5 => NbtValue::Float(f32::from_le_bytes(
                self.reader.read_exact(4, "float").ok()?.try_into().ok()?,
            )),
            6 => NbtValue::Double(f64::from_le_bytes(
                self.reader.read_exact(8, "double").ok()?.try_into().ok()?,
            )),
            7 => {
                let length = self.reader.read_collection_length("byte array").ok()?;
                NbtValue::ByteArray(self.reader.read_exact(length, "byte array").ok()?.to_vec())
            }
            8 => NbtValue::String(self.reader.read_string("string").ok()?.into()),
            9 => {
                let depth = self.state.enter_container(depth).ok()?;
                let element = self.reader.read_u8("list element tag").ok()?;
                let length = self.length()?;
                let mut items = Vec::with_capacity(length.min(64));
                for _ in 0..length {
                    items.push(self.value(element, depth)?);
                }
                NbtValue::List(items)
            }
            10 => NbtValue::Compound(self.compound(depth)?),
            11 => {
                let length = self.length()?;
                let mut items = Vec::with_capacity(length.min(64));
                for _ in 0..length {
                    items.push(self.reader.read_zigzag_i32("int array element").ok()?);
                }
                NbtValue::IntArray(items)
            }
            12 => {
                let length = self.length()?;
                let mut items = Vec::with_capacity(length.min(64));
                for _ in 0..length {
                    items.push(self.reader.read_zigzag_i64("long array element").ok()?);
                }
                NbtValue::LongArray(items)
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(out: &mut Vec<u8>, text: &str) {
        out.push(text.len() as u8);
        out.extend_from_slice(text.as_bytes());
    }

    #[test]
    fn palette_boundaries_match_the_scanner_on_semantic_errors_and_truncation() {
        let mut valid = NbtCompound::default();
        valid.insert("states", NbtValue::List(vec![NbtValue::Long(i64::MIN)]));
        let encoded = valid.encode_root().unwrap();
        for bytes in [
            encoded.as_slice(),
            &[10, 0, 3, 1, b'x', 0, 0],
            &[10, 0, 8, 2, b'i', b'd', 0, 8, 2, b'i', b'd', 0, 0],
            &[10, 0, 9, 0, 0, 2, 0],
            &[
                10, 0, 4, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 2, 0,
            ],
        ] {
            for length in 1..=bytes.len() {
                let input = &bytes[..length];
                let (tree, consumed) = NbtCompound::read_root_prefix(input);
                match BlockEntityNbt::scan_prefix(input) {
                    Ok((_, used, error)) => {
                        assert_eq!(consumed, used);
                        assert_eq!(tree.is_some(), error.is_none());
                    }
                    Err(_) => assert_eq!((tree, consumed), (None, input.len())),
                }
            }
        }
    }

    #[test]
    fn parsed_block_entity_snapshot_is_shared_and_new_bytes_refresh_it() {
        let mut bytes = vec![10, 0, 8];
        string(&mut bytes, "CustomName");
        string(&mut bytes, "old");
        bytes.push(0);
        let (source, _) = BlockEntityNbt::decode_prefix(&bytes).unwrap();
        let equal = source.clone();
        let first = source.parsed().unwrap();
        assert_eq!(first.string("CustomName"), Some("old"));
        assert!(std::sync::Arc::ptr_eq(&first, &source.parsed().unwrap()));
        assert!(std::sync::Arc::ptr_eq(&first, &equal.parsed().unwrap()));
        assert_eq!(source, equal);
        let start = bytes.len() - 4;
        bytes[start..start + 3].copy_from_slice(b"new");
        let (updated, _) = BlockEntityNbt::decode_prefix(&bytes).unwrap();
        let refreshed = updated.parsed().unwrap();
        assert_eq!(refreshed.string("CustomName"), Some("new"));
        assert!(!std::sync::Arc::ptr_eq(&first, &refreshed));
        assert_ne!(source, updated);
    }

    #[test]
    fn parses_nested_compound_with_mixed_tags() {
        let mut bytes = vec![10];
        string(&mut bytes, "");
        bytes.push(8);
        string(&mut bytes, "id");
        string(&mut bytes, "Sign");
        for axis in ["x", "y", "z"] {
            bytes.push(3);
            string(&mut bytes, axis);
            bytes.push(20); // zigzag(10)
        }
        bytes.push(1);
        string(&mut bytes, "IsWaxed");
        bytes.push(1);
        bytes.push(10);
        string(&mut bytes, "FrontText");
        bytes.push(8);
        string(&mut bytes, "Text");
        string(&mut bytes, "hi");
        bytes.push(0);
        bytes.push(0);
        let (nbt, used) = BlockEntityNbt::decode_prefix(&bytes).unwrap();
        assert_eq!(used, bytes.len());
        let root = nbt.parse().unwrap();
        assert_eq!(root.string("id"), Some("Sign"));
        assert_eq!(root.integer("x"), Some(10));
        assert_eq!(root.boolean("IsWaxed"), Some(true));
        assert_eq!(
            root.compound("FrontText").unwrap().string("Text"),
            Some("hi")
        );
        assert_eq!(root.string("missing"), None);
    }

    #[test]
    fn encoded_compounds_decode_back_to_the_same_tree() {
        let mut face = NbtCompound::default();
        face.insert("Text", NbtValue::String("line one\nline two".into()));
        face.insert("SignTextColor", NbtValue::Int(-0x0100_0000));
        let mut root = NbtCompound::default();
        root.insert("id", NbtValue::String("Sign".into()));
        root.insert("x", NbtValue::Int(-70_000));
        root.insert("y", NbtValue::Int(64));
        root.insert("z", NbtValue::Int(5));
        root.insert("big", NbtValue::Long(-5_000_000_000));
        root.insert("flag", NbtValue::Byte(1));
        root.insert("ratio", NbtValue::Float(0.5));
        root.insert("FrontText", NbtValue::Compound(face));
        root.insert(
            "list",
            NbtValue::List(vec![NbtValue::Int(3), NbtValue::Int(-4)]),
        );
        root.insert("ints", NbtValue::IntArray(vec![1, -2, 300]));
        let bytes = root.encode_root().unwrap();
        let (nbt, used) = BlockEntityNbt::decode_prefix(&bytes).unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(nbt.parse().unwrap(), root);
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;
    #[test]
    fn review_heterogeneous_lists_cannot_be_encoded() {
        let mut root = NbtCompound::default();
        root.insert(
            "values",
            NbtValue::List(vec![NbtValue::Byte(1), NbtValue::Int(2)]),
        );
        assert!(root.encode_root().is_err());
    }

    #[test]
    fn review_encoding_depth_matches_the_wire_decoder_bound() {
        let mut root = NbtCompound::default();
        for _ in 1..MAX_NBT_DEPTH {
            let mut parent = NbtCompound::default();
            parent.insert("nested", NbtValue::Compound(root));
            root = parent;
        }
        let bytes = root.encode_root().unwrap();
        assert!(BlockEntityNbt::decode_prefix(&bytes).is_ok());
        let mut parent = NbtCompound::default();
        parent.insert("nested", NbtValue::Compound(root));
        assert!(parent.encode_root().is_err());
    }
}
