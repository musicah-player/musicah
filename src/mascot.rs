//! The mascot: the logo that comes alive. The beam of the "m" is a head with
//! headphones, its three notes are the feet, and it sways to the music.

use std::time::Duration;

use ratatui::text::Line;

use crate::logo::{Grid, render};

/// In cells of the terminal.
pub const WIDTH: u16 = GRID_WIDTH as u16;
pub const HEIGHT: u16 = (GRID_HEIGHT / 2) as u16;
/// Between a movement and the next.
pub const PACE: Duration = Duration::from_millis(150);

/// The head, and a cell on each side to sway.
const GRID_WIDTH: usize = HEAD[0].len() + 2;
const GRID_HEIGHT: usize = 24;
/// Where the legs start, from the left of the head.
const LEGS: [usize; 3] = [5, 11, 17];
const LEG_WIDTH: usize = 3;
/// The row of the feet on the ground.
const GROUND: usize = 19;

/// The eyes and the mouth are holes, drawn apart.
const HEAD: [&[u8]; 14] = [
    b".......ooooooooooo.......",
    b".....ooooooooooooooo.....",
    b"....ooo...........ooo....",
    b"....oo.###########.oo....",
    b"...oo.#############.oo...",
    b"...oo###############oo...",
    b"..ooo###############ooo..",
    b".oooo###############oooo.",
    b".oooo###############oooo.",
    b".oooo###############oooo.",
    b".oooo###############oooo.",
    b"..ooo###############ooo..",
    b".....###############.....",
    b".....###############.....",
];
const FOOT: [&[u8]; 4] = [b".xxxx", b"xxxxx", b"xxxxx", b".xxx."];

/// Cells to empty on the right half of the face, from its middle. The left
/// half is the mirror.
type Holes = &'static [(usize, usize)];
const EYES_SHUT: Holes = &[(2, 8), (3, 8), (4, 8), (5, 8)];
const EYES_GLAD: Holes = &[(2, 8), (3, 7), (4, 7), (5, 8)];
const SMILE: Holes = &[(2, 10), (1, 11), (0, 11)];

/// The mascot after being on screen for this long.
pub fn lines(shown: Duration) -> Vec<Line<'static>> {
    let tick = shown.as_millis() / PACE.as_millis();
    render(&grid(usize::try_from(tick).unwrap_or(0)))
}

fn grid(tick: usize) -> Grid {
    /// Cells from the left: the middle is 1.
    const SWAY: [usize; 8] = [1, 2, 2, 1, 1, 0, 0, 1];
    let mut grid = vec![vec![b'.'; GRID_WIDTH]; GRID_HEIGHT];
    let left = SWAY[tick / 2 % SWAY.len()];
    let top = usize::from(tick % 4 >= 2);
    // The last foot keeps time.
    let hops = [0, 0, usize::from(tick % 8 < 2)];

    for ((leg, hop), color) in LEGS.into_iter().zip(hops).zip(*b"ryg") {
        let foot = GROUND - hop;
        for row in &mut grid[top + HEAD.len() - 1..=foot] {
            row[leg + 1..leg + 1 + LEG_WIDTH].fill(b'#');
        }
        stamp(&mut grid, &FOOT, leg - 1, foot, Some(color));
    }
    stamp(&mut grid, &HEAD, left, top, None);
    let eyes = if tick % 64 < 48 { EYES_SHUT } else { EYES_GLAD };
    let middle = left + HEAD[0].len() / 2;
    for &(x, y) in eyes.iter().chain(SMILE) {
        grid[top + y][middle + x] = b'.';
        grid[top + y][middle - x] = b'.';
    }
    grid
}

/// Draws the cells that are not empty, in one `color` if there is one.
fn stamp(grid: &mut Grid, shape: &[&[u8]], left: usize, top: usize, color: Option<u8>) {
    for (row, cells) in grid[top..].iter_mut().zip(shape) {
        for (cell, &new) in row[left..].iter_mut().zip(*cells) {
            if new != b'.' {
                *cell = color.unwrap_or(new);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_moves_without_changing_size() {
        let frames: Vec<_> = (0..130).map(|tick| lines(PACE * tick)).collect();
        for frame in &frames {
            assert_eq!(frame.len(), usize::from(HEIGHT));
            assert!(frame.iter().all(|line| line.width() == usize::from(WIDTH)));
        }
        assert_ne!(frames[0], frames[4]);
        assert_eq!(frames[1], frames[65]);
    }
}
