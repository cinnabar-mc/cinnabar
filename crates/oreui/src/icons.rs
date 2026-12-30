//! OreUI icons as our own pixel art (one texel = 0.2rem), matched to the
//! originals' sizes; installed artwork supplies each icon's exact alpha shape.

use crate::images::ACTION_ICONS;

use super::paint::{Bounds, Canvas};
use super::theme::{EDGE, Rgba};
use ui_engine::engine::screen::PaintError;

/// The side of a 24-texel category sprite.
pub(super) fn native_side(canvas: &Canvas<'_>) -> f32 {
    24.0 * native_scale(canvas)
}

/// Logical pixels per sprite texel. Native sprites round down at odd GUI scales; a player's
/// percentage resizes that rounded art in proportion.
pub(super) fn native_scale(canvas: &Canvas<'_>) -> f32 {
    let native = canvas.metrics.native_gui_scale;
    let texel = native * 0.5;
    let rounded = texel.floor().max(texel.min(0.5));
    rounded * canvas.rem / (super::theme::GUI_PIXELS_PER_REM * native)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Icon {
    ArrowBack,
    Cross,
    Search,
    Player,
    Pencil,
    Check,
    Filter,
    Lock,
    Trash,
    Sun,
    Off,
    Reload,
    Info,
    Warning,
    Pin,
    Pinned,
    Star,
    StarFilled,
    Play,
    Pause,
    SkipBack,
    SkipForward,
    MoveUp,
    MoveDown,
}

impl Icon {
    /// The install's atlas key for the local-originals mode.
    fn original(self) -> Option<&'static str> {
        Some(match self {
            Self::ArrowBack => ACTION_ICONS[0],
            Self::Cross => ACTION_ICONS[1],
            Self::Search => ACTION_ICONS[2],
            Self::Player => ACTION_ICONS[3],
            Self::Pencil => ACTION_ICONS[4],
            Self::Check => ACTION_ICONS[5],
            Self::Filter => ACTION_ICONS[6],
            Self::Pin
            | Self::Pinned
            | Self::Star
            | Self::StarFilled
            | Self::Play
            | Self::Pause
            | Self::SkipBack
            | Self::SkipForward
            | Self::MoveUp
            | Self::MoveDown => return None,
            Self::Lock
            | Self::Trash
            | Self::Sun
            | Self::Off
            | Self::Reload
            | Self::Info
            | Self::Warning => return None,
        })
    }

    /// Our pixel art: one row per string, `#` for a lit texel.
    fn pixels(self) -> &'static [&'static str] {
        match self {
            Self::Play => &[
                "##......", "####....", "######..", "########", "########", "######..", "####....",
                "##......",
            ],
            Self::Pause => &[
                "##..##", "##..##", "##..##", "##..##", "##..##", "##..##", "##..##", "##..##",
            ],
            Self::SkipBack => &[
                "##.....#", "##...###", "##.#####", "########", "########", "##.#####", "##...###",
                "##.....#",
            ],
            Self::SkipForward => &[
                "#.....##", "###...##", "#####.##", "########", "########", "#####.##", "###...##",
                "#.....##",
            ],
            Self::MoveUp => &[
                "...#...", "..###..", ".#####.", "#######", "..###..", "..###..", "..###..",
            ],
            Self::MoveDown => &[
                "..###..", "..###..", "..###..", "#######", ".#####.", "..###..", "...#...",
            ],
            Self::Star => &[
                ".....#.....",
                "....#.#....",
                "....#.#....",
                "####...####",
                ".#.......#.",
                "..#.....#..",
                "...#...#...",
                "..#.###.#..",
                ".#.#...#.#.",
                ".##.....##.",
            ],
            Self::StarFilled => &[
                ".....#.....",
                "....###....",
                "....###....",
                "###########",
                ".#########.",
                "..#######..",
                "..#######..",
                "..#######..",
                ".###...###.",
                ".#.......#.",
            ],
            Self::Pin => &[
                ".#######.",
                "..#...#..",
                "..#...#..",
                "..#...#..",
                ".#.....#.",
                "#########",
                "....#....",
                "....#....",
                "....#....",
            ],
            Self::Pinned => &[
                ".#######.",
                "..#####..",
                "..#####..",
                "..#####..",
                ".#######.",
                "#########",
                "....#....",
                "....#....",
                "....#....",
            ],
            Self::Sun => &[
                ".....##.....",
                ".....##.....",
                ".##......##.",
                ".##.####.##.",
                "...######...",
                "##.######.##",
                "##.######.##",
                "...######...",
                ".##.####.##.",
                ".##......##.",
                ".....##.....",
                ".....##.....",
            ],
            Self::Off => &[
                "....####....",
                "..##....##..",
                ".#.......##.",
                ".#......#.#.",
                "#......#...#",
                "#.....#....#",
                "#....#.....#",
                "#...#......#",
                ".#.#......#.",
                ".##.......#.",
                "..##....##..",
                "....####....",
            ],
            Self::Reload => &[
                "....####....",
                "..##....##.#",
                ".#........##",
                ".#.......###",
                "#...........",
                "#...........",
                "#...........",
                "#..........#",
                ".#........#.",
                ".#........#.",
                "..##....##..",
                "....####....",
            ],
            Self::Info => &[
                ".##.", ".##.", "....", "###.", ".##.", ".##.", ".##.", ".##.", "####",
            ],
            Self::Warning => &[
                ".....##.....",
                ".....##.....",
                "....####....",
                "....####....",
                "...##..##...",
                "...##..##...",
                "..###..###..",
                "..###..###..",
                ".##########.",
                ".####..####.",
                "############",
                "############",
            ],
            Self::Trash => &[
                ".........",
                "..#####..",
                "..#...#..",
                "#########",
                ".........",
                ".#.....#.",
                ".#.#.#.#.",
                ".#.#.#.#.",
                ".#.#.#.#.",
                ".#.#.#.#.",
                ".#.#.#.#.",
                ".#.....#.",
                ".#######.",
            ],
            Self::Lock => &[
                "....####....",
                "...######...",
                "..##....##..",
                "..##....##..",
                "..##....##..",
                ".##########.",
                ".##########.",
                ".####..####.",
                ".####..####.",
                ".##########.",
                ".##########.",
                ".##########.",
            ],
            Self::Filter => &[
                "......##....",
                "############",
                "......##....",
                "............",
                "..##........",
                "############",
                "..##........",
                "............",
                ".......##...",
                "############",
                ".......##...",
                "............",
            ],
            Self::ArrowBack => &[
                "....##......",
                "...##.......",
                "..##........",
                ".###########",
                "############",
                ".###########",
                "..##........",
                "...##.......",
                "....##......",
            ],
            Self::Cross => &[
                "##...##", ".##.##.", "..###..", "...#...", "..###..", ".##.##.", "##...##",
            ],
            Self::Search => &[
                "..####......",
                ".#....#.....",
                "#......#....",
                "#......#....",
                "#......#....",
                "#......#....",
                ".#....#.....",
                "..####.#....",
                ".......##...",
                "........##..",
                ".........##.",
                "..........##",
            ],
            Self::Player => &[
                "..####..", "..####..", "..####..", "..####..", "........", ".######.", "########",
                "########", "########",
            ],
            Self::Pencil => &[
                "............",
                "........###.",
                ".......#####",
                "......#####.",
                ".....#####..",
                "....#####...",
                "...#####....",
                "..#####.....",
                ".#####......",
                ".####.......",
                ".###........",
                "............",
            ],
            Self::Check => &[
                "......##", ".....##.", "#...##..", "##.##...", ".###....", "..#.....",
            ],
        }
    }

    /// Texel size of our art.
    pub(super) fn texels(self) -> [usize; 2] {
        if self == Self::Player {
            return [12, 12];
        }
        let rows = self.pixels();
        [rows.first().map_or(0, |row| row.len()), rows.len()]
    }
}

/// Draws `icon` with its top-left at `at`, one texel per 0.2rem (tinted by `color`).
pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    icon: Icon,
    at: [f32; 2],
    color: Rgba,
) -> Result<(), PaintError> {
    let color = canvas.appearance.ink(color);
    let texel = canvas.r(EDGE);
    let [width, height] = icon.texels();
    let bounds: Bounds = [
        at[0],
        at[1],
        at[0] + width as f32 * texel,
        at[1] + height as f32 * texel,
    ];
    if let Some(key) = icon.original()
        && canvas.masked_sprite(key, bounds, color)?
    {
        return Ok(());
    }
    for (row, line) in icon.pixels().iter().enumerate() {
        // Runs of lit texels become one fill each.
        let bytes = line.as_bytes();
        let mut column = 0;
        while column < bytes.len() {
            if bytes[column] != b'#' {
                column += 1;
                continue;
            }
            let start = column;
            while column < bytes.len() && bytes[column] == b'#' {
                column += 1;
            }
            let top = at[1] + row as f32 * texel;
            canvas.fill(
                [
                    at[0] + start as f32 * texel,
                    top,
                    at[0] + column as f32 * texel,
                    top + texel,
                ],
                color,
            )?;
        }
    }
    Ok(())
}

/// Draws `icon` centred in `bounds`, snapped to whole pixels.
pub(super) fn draw_centred(
    canvas: &mut Canvas<'_>,
    icon: Icon,
    bounds: Bounds,
    color: Rgba,
) -> Result<(), PaintError> {
    let [width, height] = icon.texels().map(|texels| canvas.r(texels as f32 * EDGE));
    draw(
        canvas,
        icon,
        [
            ((bounds[0] + bounds[2] - width) * 0.5).round(),
            ((bounds[1] + bounds[3] - height) * 0.5).round(),
        ],
        color,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn art_rows_are_rectangular() {
        for icon in [
            Icon::ArrowBack,
            Icon::Cross,
            Icon::Search,
            Icon::Player,
            Icon::Check,
            Icon::Filter,
            Icon::Lock,
            Icon::Trash,
            Icon::Sun,
            Icon::Off,
            Icon::Reload,
            Icon::Info,
            Icon::Warning,
            Icon::Pin,
            Icon::Pinned,
            Icon::Star,
            Icon::StarFilled,
            Icon::MoveUp,
            Icon::MoveDown,
        ] {
            let width = icon.pixels()[0].len();
            assert!(
                icon.pixels().iter().all(|row| row.len() == width),
                "{icon:?}"
            );
        }
    }
}
