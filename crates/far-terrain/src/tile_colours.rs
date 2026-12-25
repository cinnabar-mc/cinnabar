//! Fits the colours of runs below the surface into the tile's one colour per cell.

use std::collections::HashMap;

use crate::{
    SurfaceRun,
    config::TILE_CELLS,
    quad::{CODED_CELLS, TRANSLUCENT_CELLS, translucent_code},
    tile_mesh::TileGrid,
};

/// Colours this close share a texel, so lower runs of one look merge.
fn look(rgb: [u8; 3]) -> [u8; 3] {
    rgb.map(|channel| channel >> 3)
}

/// A tile's colour texels and how each run's quads find theirs. Surface runs read their own
/// cell. A lower run names a cell of the same look; if there is none, it takes over the texel
/// of a cell that is empty or can name another cell of its own look instead. Translucent runs
/// do the same among the few cells their codes reach.
pub(crate) struct TileColours {
    pub(crate) texels: Vec<[u8; 3]>,
    /// Cells whose texel was taken over, with the code of the colour they had.
    moved: HashMap<usize, u16>,
    codes: HashMap<[u8; 3], u16>,
    /// The cell each translucent look takes its colour from.
    translucent: HashMap<[u8; 3], usize>,
}

impl TileColours {
    pub(crate) fn new(grid: &TileGrid) -> Self {
        let runs = |cell: usize| grid.runs(cell % TILE_CELLS, cell / TILE_CELLS);
        let surface = |cell: usize| runs(cell).solid.first().map(|run| run.rgb);
        let mut texels: Vec<[u8; 3]> = (0..TILE_CELLS * TILE_CELLS)
            .map(|cell| surface(cell).unwrap_or_default())
            .collect();
        let mut codes = HashMap::new();
        let mut spare = Vec::new();
        for cell in 0..CODED_CELLS {
            match surface(cell).map(look) {
                Some(look) if !codes.contains_key(&look) => {
                    codes.insert(look, cell as u16 + 1);
                }
                _ => spare.push(cell),
            }
        }
        // Taking over an empty cell splits no surface quad, so those go first.
        spare.sort_by_key(|&cell| surface(cell).is_none());
        let mut moved = HashMap::new();
        // Lower runs reach far more cells, so translucent ones choose first.
        let mut translucent = HashMap::new();
        for run in (0..texels.len()).flat_map(|cell| runs(cell).translucent) {
            let look = look(run.rgb);
            if translucent.contains_key(&look) {
                continue;
            }
            let known = codes.get(&look).map(|&code| usize::from(code) - 1);
            let cell = if let Some(cell) = known.filter(|&cell| cell < TRANSLUCENT_CELLS) {
                cell
            } else if let Some(index) = spare.iter().rposition(|&cell| cell < TRANSLUCENT_CELLS) {
                let cell = spare.remove(index);
                if let Some(rgb) = surface(cell) {
                    moved.insert(cell, codes[&self::look(rgb)]);
                }
                texels[cell] = run.rgb;
                codes.entry(look).or_insert(cell as u16 + 1);
                cell
            } else {
                nearest(&texels[..TRANSLUCENT_CELLS], run.rgb)
            };
            translucent.insert(look, cell);
        }
        for run in (0..texels.len()).flat_map(|cell| runs(cell).solid.iter().skip(1)) {
            if codes.contains_key(&look(run.rgb)) {
                continue;
            }
            let code = if let Some(cell) = spare.pop() {
                if let Some(rgb) = surface(cell) {
                    moved.insert(cell, codes[&look(rgb)]);
                }
                texels[cell] = run.rgb;
                cell as u16 + 1
            } else {
                nearest(&texels[..CODED_CELLS], run.rgb) as u16 + 1
            };
            codes.insert(look(run.rgb), code);
        }
        Self {
            texels,
            moved,
            codes,
            translucent,
        }
    }

    /// The code packed in quads of a translucent run.
    pub(crate) fn translucent_code(&self, run: &SurfaceRun) -> u16 {
        translucent_code(self.translucent[&look(run.rgb)], run.opacity)
    }

    /// The code packed in quads of solid run `slot` of a cell, whose colour is `rgb`.
    pub(crate) fn code(&self, cell: usize, slot: usize, rgb: [u8; 3]) -> u16 {
        if slot == 0 {
            self.moved.get(&cell).copied().unwrap_or(0)
        } else {
            self.codes[&look(rgb)]
        }
    }
}

/// The cell of the closest texel, for tiles with more looks than codes.
fn nearest(texels: &[[u8; 3]], rgb: [u8; 3]) -> usize {
    let distance = |texel: &[u8; 3]| -> u32 {
        texel
            .iter()
            .zip(rgb)
            .map(|(a, b)| u32::from(a.abs_diff(b)).pow(2))
            .sum()
    };
    (0..texels.len())
        .min_by_key(|&cell| distance(&texels[cell]))
        .unwrap_or_default()
}
