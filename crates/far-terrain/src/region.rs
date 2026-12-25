//! Regions of 32×32 columns, the unit of disk reads, writes and eviction.

use std::collections::BTreeMap;

use crate::{
    ColumnPos, EncodedSummary, Versioned,
    summary::{MAX_COLUMN_SURFACES, MAX_ENCODED_BYTES, SURFACE_BYTES, split_encoded, write_header},
};

/// Columns along one side of a region.
pub const REGION_SIDE: i32 = 32;
const REGION_COLUMNS: usize = (REGION_SIDE * REGION_SIDE) as usize;
/// Ends in the region format, 2. Format 1 files end in an ASCII digit.
const MAGIC: &[u8; 8] = b"CNBRLOD\x02";
/// Slot, payload length, content hash and version.
const ENTRY_BYTES: usize = 2 + 4 + 8 + 8;
const CHECKSUM_BYTES: usize = 8;
/// First byte of a column stored as it was given.
const VERBATIM: u8 = 0;
/// First byte of a column whose surfaces are references into the region's table.
const SHARED: u8 = 1;
/// Largest reference a full region needs.
const MAX_REFERENCE_BYTES: usize = 3;
const _: () = assert!(REGION_COLUMNS * MAX_COLUMN_SURFACES <= 1 << (7 * MAX_REFERENCE_BYTES));
/// Maximum canonical region size, including its tables and integrity trailer. A surface no
/// other column shares costs its table entry and one reference.
pub(crate) const MAX_REGION_BYTES: usize = MAGIC.len()
    + 2
    + 4
    + REGION_COLUMNS
        * (ENTRY_BYTES + 1 + MAX_ENCODED_BYTES + MAX_COLUMN_SURFACES * MAX_REFERENCE_BYTES)
    + CHECKSUM_BYTES;
/// Persisted clocks reserve half their range for recovery before arithmetic can overflow.
pub(crate) const MAX_VERSION: u64 = u64::MAX / 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RegionPos {
    pub x: i32,
    pub z: i32,
}

impl RegionPos {
    #[must_use]
    pub const fn of(column: ColumnPos) -> Self {
        Self {
            x: column.x.div_euclid(REGION_SIDE),
            z: column.z.div_euclid(REGION_SIDE),
        }
    }

    /// The column at `index` within this region.
    #[must_use]
    pub const fn column(self, index: u16) -> ColumnPos {
        ColumnPos::new(
            self.x * REGION_SIDE + index as i32 % REGION_SIDE,
            self.z * REGION_SIDE + index as i32 / REGION_SIDE,
        )
    }

    /// Squared distance, in columns, from `column` to this region's nearest column.
    #[must_use]
    pub(crate) fn distance_squared(self, column: ColumnPos) -> i64 {
        let axis = |region: i32, column: i32| {
            let low = i64::from(region) * i64::from(REGION_SIDE);
            let column = i64::from(column);
            (column - column.clamp(low, low + i64::from(REGION_SIDE) - 1)).pow(2)
        };
        axis(self.x, column.x) + axis(self.z, column.z)
    }

    /// File name inside a namespace directory.
    #[must_use]
    pub fn file_name(self) -> String {
        format!("r.{}.{}.lod", self.x, self.z)
    }

    /// Parses [`RegionPos::file_name`] output.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let rest = name.strip_prefix("r.")?.strip_suffix(".lod")?;
        let (x, z) = rest.split_once('.')?;
        Some(Self {
            x: x.parse().ok()?,
            z: z.parse().ok()?,
        })
    }
}

/// `column`'s slot within its region.
#[must_use]
pub const fn region_index(column: ColumnPos) -> u16 {
    (column.z.rem_euclid(REGION_SIDE) * REGION_SIDE + column.x.rem_euclid(REGION_SIDE)) as u16
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("far-terrain region file is malformed")]
pub struct RegionDecodeError;

/// True for the start of a region file this build cannot read, such as an older format.
pub(crate) fn is_stale_header(header: [u8; 8]) -> bool {
    header != *MAGIC
}

/// Serialises summaries keyed by region slot, keeping the highest version of each slot. Their
/// materials and biomes share one table, so a column costs references to it.
#[must_use]
pub fn encode_region(columns: &[(u16, Versioned)]) -> Vec<u8> {
    let mut latest = BTreeMap::<u16, &Versioned>::new();
    for (index, column) in columns {
        let newest = latest.entry(*index).or_insert(column);
        if column.version >= newest.version {
            *newest = column;
        }
    }
    let mut table = BTreeMap::<[u8; SURFACE_BYTES], u32>::new();
    for column in latest.values() {
        if let Some((surfaces, _)) = split_encoded(&column.summary.bytes) {
            table.extend(surfaces.iter().map(|surface| (*surface, 0)));
        }
    }
    for (reference, index) in table.values_mut().zip(0..) {
        *reference = index;
    }
    let mut payload = Vec::new();
    let mut bytes = Vec::with_capacity(MAGIC.len() + 2 + latest.len() * ENTRY_BYTES);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&(latest.len() as u16).to_le_bytes());
    for (index, column) in &latest {
        let start = payload.len();
        match split_encoded(&column.summary.bytes) {
            Some((surfaces, planes)) => {
                payload.push(SHARED);
                push_varint(&mut payload, surfaces.len() as u32);
                for surface in surfaces {
                    push_varint(&mut payload, table[surface]);
                }
                payload.extend_from_slice(planes);
            }
            None => {
                payload.push(VERBATIM);
                payload.extend_from_slice(&column.summary.bytes);
            }
        }
        bytes.extend_from_slice(&index.to_le_bytes());
        bytes.extend_from_slice(&((payload.len() - start) as u32).to_le_bytes());
        bytes.extend_from_slice(&column.summary.hash.to_le_bytes());
        bytes.extend_from_slice(&column.version.to_le_bytes());
    }
    bytes.extend_from_slice(&(table.len() as u32).to_le_bytes());
    for surface in table.keys() {
        bytes.extend_from_slice(surface);
    }
    bytes.extend_from_slice(&payload);
    let checksum = xxhash_rust::xxh64::xxh64(&bytes, 0);
    bytes.extend_from_slice(&checksum.to_le_bytes());
    bytes
}

/// Reads [`encode_region`] output, rejecting any inconsistency rather than reading part.
pub fn decode_region(bytes: &[u8]) -> Result<Vec<(u16, Versioned)>, RegionDecodeError> {
    if bytes.len() > MAX_REGION_BYTES {
        return Err(RegionDecodeError);
    }
    decode_columns(bytes).ok_or(RegionDecodeError)
}

fn decode_columns(bytes: &[u8]) -> Option<Vec<(u16, Versioned)>> {
    let (bytes, checksum) = bytes.split_last_chunk::<CHECKSUM_BYTES>()?;
    if xxhash_rust::xxh64::xxh64(bytes, 0).to_le_bytes() != *checksum {
        return None;
    }
    let (count, rest) = bytes.strip_prefix(MAGIC)?.split_first_chunk::<2>()?;
    let count = usize::from(u16::from_le_bytes(*count));
    if count > REGION_COLUMNS {
        return None;
    }
    let (entries, rest) = rest.split_at_checked(count * ENTRY_BYTES)?;
    let (surfaces, rest) = rest.split_first_chunk::<4>()?;
    let surfaces = (u32::from_le_bytes(*surfaces) as usize).checked_mul(SURFACE_BYTES)?;
    let (surfaces, mut payload) = rest.split_at_checked(surfaces)?;
    let surfaces = surfaces.as_chunks::<SURFACE_BYTES>().0;
    let mut columns = Vec::with_capacity(count);
    for entry in entries.as_chunks::<ENTRY_BYTES>().0 {
        let index = u16::from_le_bytes([entry[0], entry[1]]);
        let len = u32::from_le_bytes(entry[2..6].try_into().expect("four bytes")) as usize;
        let hash = u64::from_le_bytes(entry[6..14].try_into().expect("eight bytes"));
        let version = u64::from_le_bytes(entry[14..22].try_into().expect("eight bytes"));
        if usize::from(index) >= REGION_COLUMNS || version > MAX_VERSION {
            return None;
        }
        let (stored, next) = payload.split_at_checked(len)?;
        payload = next;
        columns.push((
            index,
            Versioned {
                version,
                summary: EncodedSummary {
                    hash,
                    bytes: restore_column(stored, surfaces)?.into(),
                },
            },
        ));
    }
    payload.is_empty().then_some(columns)
}

/// Rebuilds a column's own encoding from its stored form.
fn restore_column(stored: &[u8], table: &[[u8; SURFACE_BYTES]]) -> Option<Vec<u8>> {
    let (&form, mut rest) = stored.split_first()?;
    let bytes = match form {
        VERBATIM => rest.to_vec(),
        SHARED => {
            let count = take_varint(&mut rest)? as usize;
            if count > MAX_COLUMN_SURFACES {
                return None;
            }
            let surfaces = (0..count)
                .map(|_| table.get(take_varint(&mut rest)? as usize).copied())
                .collect::<Option<Vec<_>>>()?;
            let mut bytes = Vec::with_capacity(count * SURFACE_BYTES + rest.len() + 3);
            write_header(&mut bytes, surfaces.into_iter());
            bytes.extend_from_slice(rest);
            bytes
        }
        _ => return None,
    };
    (bytes.len() <= MAX_ENCODED_BYTES).then_some(bytes)
}

/// Appends `value` seven bits at a time, lowest first.
fn push_varint(bytes: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

/// Takes a [`push_varint`] value of up to four bytes off the front of `bytes`.
fn take_varint(bytes: &mut &[u8]) -> Option<u32> {
    let mut value = 0;
    for shift in [0, 7, 14, 21] {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        value |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}
