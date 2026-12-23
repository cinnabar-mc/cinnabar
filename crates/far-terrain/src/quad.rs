//! The packed quad the mesher writes and `far_terrain.wesl` reads.

use crate::{SpanLight, config::TILE_CELLS};

/// Faces as packed in a quad's first word.
pub const FACE_UP: u32 = 0;
pub const FACE_POSITIVE_X: u32 = 1;
pub const FACE_NEGATIVE_X: u32 = 2;
pub const FACE_POSITIVE_Z: u32 = 3;
pub const FACE_NEGATIVE_Z: u32 = 4;
pub const FACE_DOWN: u32 = 5;

/// Bits of a cell coordinate, and of a length in cells less one.
pub const QUAD_CELL_BITS: u32 = TILE_CELLS.ilog2();
pub const QUAD_FACE_BITS: u32 = 3;
/// Bits of a signed height: every block a signed-byte section index can name.
pub const QUAD_HEIGHT_BITS: u32 = 12;
/// Bits left for the colour code beside the cell, length and face.
const COLOUR_BITS: u32 = u32::BITS - 3 * QUAD_CELL_BITS - QUAD_FACE_BITS;
/// Cells a colour code can name; code 0 means each cell's own colour.
pub(crate) const CODED_CELLS: usize = (1 << COLOUR_BITS) - 1;
/// Bits of a translucent quad's colour code that hold its opacity, above those naming its cell.
pub const QUAD_OPACITY_BITS: u32 = 4;
pub const QUAD_TRANSLUCENT_CELL_BITS: u32 = COLOUR_BITS - QUAD_OPACITY_BITS;
/// Cells a translucent quad can take its colour from: the tile's first ones.
pub(crate) const TRANSLUCENT_CELLS: usize = 1 << QUAD_TRANSLUCENT_CELL_BITS;

const _: () = assert!(TILE_CELLS.is_power_of_two() && CODED_CELLS <= TILE_CELLS * TILE_CELLS);
const _: () = assert!(TRANSLUCENT_CELLS <= CODED_CELLS);
const _: () = assert!(2 * QUAD_HEIGHT_BITS + u8::BITS == u32::BITS);

/// `[x | z | run | face | colour, top | bottom or length | light]`, lowest bits first.
pub type PackedQuad = [u32; 2];

/// One face of a tile in cells, with heights in blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FarQuad {
    pub face: u32,
    /// Lowest cell the face belongs to, on both axes.
    pub x: u32,
    pub z: u32,
    /// Cells along X; zero for a face on an X plane.
    pub width: u32,
    /// Cells along Z; zero for a face on a Z plane.
    pub length: u32,
    pub top: i16,
    /// Equal to `top` for a level face.
    pub bottom: i16,
    pub light: SpanLight,
    /// Zero for each cell's own colour, else one past the cell whose colour is taken. Quads of a
    /// tile's translucent layer name theirs as [`split_translucent_code`] reads it.
    pub colour: u16,
}

impl FarQuad {
    /// Heights past [`QUAD_HEIGHT_BITS`] are clamped.
    #[must_use]
    pub fn pack(self) -> PackedQuad {
        let height = |y: i16| {
            let limit = 1_i16 << (QUAD_HEIGHT_BITS - 1);
            y.clamp(-limit, limit - 1) as u32 & mask(QUAD_HEIGHT_BITS)
        };
        let (run, second) = match self.face {
            FACE_UP | FACE_DOWN => (self.width, self.length - 1),
            FACE_POSITIVE_X | FACE_NEGATIVE_X => (self.length, height(self.bottom)),
            _ => (self.width, height(self.bottom)),
        };
        [
            self.x
                | self.z << QUAD_CELL_BITS
                | (run - 1) << (2 * QUAD_CELL_BITS)
                | self.face << (3 * QUAD_CELL_BITS)
                | u32::from(self.colour) << (3 * QUAD_CELL_BITS + QUAD_FACE_BITS),
            height(self.top)
                | second << QUAD_HEIGHT_BITS
                | u32::from(self.light.packed()) << (2 * QUAD_HEIGHT_BITS),
        ]
    }

    /// Reads [`FarQuad::pack`] output.
    #[must_use]
    pub fn unpack([place, extent]: PackedQuad) -> Self {
        let cells = |shift: u32| place >> shift & mask(QUAD_CELL_BITS);
        let height = |shift: u32| {
            let unused = u32::BITS - QUAD_HEIGHT_BITS;
            ((extent << (unused - shift)) as i32 >> unused) as i16
        };
        let face = place >> (3 * QUAD_CELL_BITS) & mask(QUAD_FACE_BITS);
        let run = cells(2 * QUAD_CELL_BITS) + 1;
        let top = height(0);
        let (width, length, bottom) = match face {
            FACE_UP | FACE_DOWN => (
                run,
                (extent >> QUAD_HEIGHT_BITS & mask(QUAD_HEIGHT_BITS)) + 1,
                top,
            ),
            FACE_POSITIVE_X | FACE_NEGATIVE_X => (0, run, height(QUAD_HEIGHT_BITS)),
            _ => (run, 0, height(QUAD_HEIGHT_BITS)),
        };
        Self {
            face,
            x: cells(0),
            z: cells(QUAD_CELL_BITS),
            width,
            length,
            top,
            bottom,
            light: SpanLight::from_packed((extent >> (2 * QUAD_HEIGHT_BITS)) as u8),
            colour: (place >> (3 * QUAD_CELL_BITS + QUAD_FACE_BITS)) as u16,
        }
    }
}

/// The colour code of a translucent quad: the cell whose colour it takes and its opacity of
/// 255, rounded to an even step above zero.
pub(crate) fn translucent_code(cell: usize, opacity: u8) -> u16 {
    debug_assert!(cell < TRANSLUCENT_CELLS);
    let steps = 1 << QUAD_OPACITY_BITS;
    let step = ((u32::from(opacity) * steps + 127) / 255).max(1) - 1;
    (cell as u32 | step << QUAD_TRANSLUCENT_CELL_BITS) as u16
}

/// Reads a translucent quad's colour code as its cell and its opacity in 0..=1.
#[must_use]
pub fn split_translucent_code(code: u16) -> (usize, f32) {
    let code = u32::from(code);
    let step = code >> QUAD_TRANSLUCENT_CELL_BITS;
    (
        (code & mask(QUAD_TRANSLUCENT_CELL_BITS)) as usize,
        (step + 1) as f32 / (1 << QUAD_OPACITY_BITS) as f32,
    )
}

const fn mask(bits: u32) -> u32 {
    (1 << bits) - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every field survives at its limits, on every face.
    #[test]
    fn quads_round_trip_at_their_limits() {
        let last = TILE_CELLS as u32;
        for face in [
            FACE_UP,
            FACE_POSITIVE_X,
            FACE_NEGATIVE_X,
            FACE_POSITIVE_Z,
            FACE_NEGATIVE_Z,
            FACE_DOWN,
        ] {
            let level = matches!(face, FACE_UP | FACE_DOWN);
            let on_x = matches!(face, FACE_POSITIVE_X | FACE_NEGATIVE_X);
            for (x, z, run, top, bottom, light, colour) in [
                (0, 0, 1, -2047, -2048, SpanLight::new(0, 0), 0),
                (last - 1, 0, last, 2047, -64, SpanLight::new(15, 0), 1),
                (3, last - 1, 7, 320, -2048, SpanLight::new(2, 15), 2047),
            ] {
                let quad = FarQuad {
                    face,
                    x,
                    z,
                    width: if on_x { 0 } else { run },
                    length: match (level, on_x) {
                        (true, _) => last + 1 - run,
                        (false, true) => run,
                        (false, false) => 0,
                    },
                    top,
                    bottom: if level { top } else { bottom },
                    light,
                    colour,
                };
                assert_eq!(FarQuad::unpack(quad.pack()), quad);
            }
        }
    }

    /// Every cell and opacity step fits the colour code, and full opacity stays full.
    #[test]
    fn translucent_codes_round_trip() {
        for cell in [0, 1, TRANSLUCENT_CELLS - 1] {
            for opacity in 0..=u8::MAX {
                let code = translucent_code(cell, opacity);
                assert!(u32::from(code) < 1 << COLOUR_BITS);
                let (named, read) = split_translucent_code(code);
                assert_eq!(named, cell);
                let step = 1.0 / (1 << QUAD_OPACITY_BITS) as f32;
                assert!((read - f32::from(opacity) / 255.0).abs() <= step);
                assert!(read > 0.0);
            }
            assert_eq!(
                split_translucent_code(translucent_code(cell, u8::MAX)).1,
                1.0
            );
        }
    }
}
