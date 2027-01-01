//! The musicah logo: three joined notes that read as an "m", drawn with
//! terminal blocks. Only the terminal's own colors are used, so it follows the
//! theme of whoever looks at it.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

/// Logo used unless `logo` in `config.toml` names another one.
pub const DEFAULT: &str = "sources";

/// Cells between the left edges of two notes.
const NOTE_STEP: usize = 5;
/// Rows of the beam that joins the notes.
const BEAM_ROWS: usize = 3;
/// Row where the note heads rest.
const REST: usize = 8;
const NOTES_WIDTH: usize = 14;
const NOTES_HEIGHT: usize = 12;

/// A drawing on a grid of square cells: `.` empty, `#` text color, `o` accent,
/// `d` shadow, `r`/`y`/`g` red, yellow and green.
#[derive(Debug, PartialEq, Eq)]
pub struct Logo {
    pub name: &'static str,
    motion: Motion,
    rows: &'static [&'static str],
}

/// How the logo comes in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Motion {
    /// Uncovered from left to right.
    Wipe,
    /// The beam is drawn, the notes drop one by one and then hop in a wave.
    Notes { soft: bool, finish: Finish },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Finish {
    Plain,
    Shadow,
    /// One color for each source: YouTube, SoundCloud and local files.
    Sources,
}

pub(crate) type Grid = Vec<Vec<u8>>;

pub fn find(name: &str) -> Option<&'static Logo> {
    LOGOS.iter().find(|logo| logo.name == name)
}

pub fn names() -> impl Iterator<Item = &'static str> {
    LOGOS.iter().map(|logo| logo.name)
}

impl Logo {
    pub fn width(&self) -> usize {
        self.rows[0].len()
    }

    /// Height in terminal rows: each one holds two cells.
    pub fn height(&self) -> usize {
        self.rows.len().div_ceil(2)
    }

    pub fn lines(&self) -> Vec<Line<'static>> {
        render(&self.grid())
    }

    /// The whole animation. The last frame is the logo itself.
    pub fn frames(&self) -> Vec<Vec<Line<'static>>> {
        self.grids().iter().map(render).collect()
    }

    /// The part of the animation that can repeat while something is loading.
    pub fn loop_frames(&self) -> Vec<Vec<Line<'static>>> {
        match self.motion {
            Motion::Wipe => vec![self.lines()],
            Motion::Notes { soft, finish } => wave(soft, finish).iter().map(render).collect(),
        }
    }

    fn grid(&self) -> Grid {
        self.rows
            .iter()
            .map(|row| row.as_bytes().to_vec())
            .collect()
    }

    fn grids(&self) -> Vec<Grid> {
        let Motion::Notes { soft, finish } = self.motion else {
            return (0..=self.width())
                .map(|shown| {
                    let mut grid = self.grid();
                    grid.iter_mut().for_each(|row| row[shown..].fill(b'.'));
                    grid
                })
                .collect();
        };
        const DROP: [usize; 6] = [3, 4, 6, 8, 7, 8];
        let mut frames: Vec<Grid> = (0..13)
            .map(|frame: usize| {
                let tops = std::array::from_fn(|note| {
                    let age = frame.checked_sub(3 * note + 1)?;
                    Some(DROP[age.min(DROP.len() - 1)])
                });
                notes(tops, 2 * frame, soft, finish)
            })
            .collect();
        frames.extend(wave(soft, finish));
        frames.extend(wave(soft, finish));
        frames
    }
}

fn wave(soft: bool, finish: Finish) -> Vec<Grid> {
    const HOP: [usize; 7] = [7, 6, 5, 5, 6, 7, 8];
    (0..11)
        .map(|frame: usize| {
            let tops = std::array::from_fn(|note| {
                let hop = frame.checked_sub(2 * note).and_then(|age| HOP.get(age));
                Some(hop.copied().unwrap_or(REST))
            });
            notes(tops, NOTES_WIDTH, soft, finish)
        })
        .collect()
}

/// Draws the three notes with their heads at the given rows (`None`: not there
/// yet) and `beam` cells of the beam.
fn notes(tops: [Option<usize>; 3], beam: usize, soft: bool, finish: Finish) -> Grid {
    const SQUARE_HEAD: [&[u8; 4]; 4] = [b"oooo"; 4];
    const SOFT_HEAD: [&[u8; 4]; 4] = [b".ooo", b"oooo", b"oooo", b".oo."];
    let head = if soft { SOFT_HEAD } else { SQUARE_HEAD };
    let mut grid = vec![vec![b'.'; NOTES_WIDTH]; NOTES_HEIGHT];
    for (note, top) in tops.into_iter().enumerate() {
        let Some(top) = top else { continue };
        let left = NOTE_STEP * note;
        for row in &mut grid[BEAM_ROWS..=top] {
            row[left + 2..left + 4].fill(b'#');
        }
        for (row, cells) in grid[top..].iter_mut().zip(head) {
            for (cell, &new) in row[left..].iter_mut().zip(cells) {
                if new != b'.' {
                    *cell = if finish == Finish::Sources {
                        b"ryg"[note]
                    } else {
                        new
                    };
                }
            }
        }
    }
    for (y, row) in grid.iter_mut().take(BEAM_ROWS).enumerate() {
        // The soft version has its top right corner cut.
        let end = if soft && y == 0 {
            NOTES_WIDTH - 1
        } else {
            NOTES_WIDTH
        };
        row[2..end.min(2 + beam)].fill(b'#');
    }
    if finish == Finish::Shadow {
        with_shadow(&grid)
    } else {
        grid
    }
}

/// Adds a shadow one cell to the right and one below.
fn with_shadow(grid: &Grid) -> Grid {
    let at = |x: Option<usize>, y: Option<usize>| {
        let cell = grid.get(y?)?.get(x?)?;
        (*cell != b'.').then_some(*cell)
    };
    (0..=grid.len())
        .map(|y| {
            (0..=grid[0].len())
                .map(|x| {
                    let caster = at(x.checked_sub(1), y.checked_sub(1)).map(|_| b'd');
                    at(Some(x), Some(y)).or(caster).unwrap_or(b'.')
                })
                .collect()
        })
        .collect()
}

fn color(cell: u8) -> Color {
    match cell {
        b'o' => Color::Cyan,
        b'd' => Color::DarkGray,
        b'r' => Color::Red,
        b'y' => Color::Yellow,
        b'g' => Color::Green,
        _ => Color::Reset,
    }
}

/// Half blocks keep the cells square: a character is two cells, one above the
/// other.
pub(crate) fn render(grid: &Grid) -> Vec<Line<'static>> {
    let empty = vec![b'.'; grid[0].len()];
    grid.chunks(2)
        .map(|pair| {
            let below = pair.get(1).unwrap_or(&empty);
            let mut spans: Vec<Span<'static>> = Vec::new();
            for (&top, &bottom) in pair[0].iter().zip(below) {
                let fg = |cell| Style::new().fg(color(cell));
                let (glyph, style) = match (top, bottom) {
                    (b'.', b'.') => (' ', Style::new()),
                    (a, b) if a == b => ('█', fg(a)),
                    (a, b'.') => ('▀', fg(a)),
                    (b'.', b) => ('▄', fg(b)),
                    // The text color cannot be a background.
                    (a, b'#') => ('▄', fg(b'#').bg(color(a))),
                    (a, b) => ('▀', fg(a).bg(color(b))),
                };
                match spans.last_mut() {
                    Some(span) if span.style == style => span.content.to_mut().push(glyph),
                    _ => spans.push(Span::styled(glyph.to_string(), style)),
                }
            }
            Line::from(spans)
        })
        .collect()
}

#[rustfmt::skip]
static LOGOS: &[Logo] = &[
    Logo {
        name: "square",
        motion: Motion::Notes { soft: false, finish: Finish::Plain },
        rows: &[
            "..############",
            "..############",
            "..############",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "oooo.oooo.oooo",
            "oooo.oooo.oooo",
            "oooo.oooo.oooo",
            "oooo.oooo.oooo",
        ],
    },
    Logo {
        name: "soft",
        motion: Motion::Notes { soft: true, finish: Finish::Plain },
        rows: &[
            "..###########.",
            "..############",
            "..############",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            ".ooo..ooo..ooo",
            "oooo.oooo.oooo",
            "oooo.oooo.oooo",
            ".oo...oo...oo.",
        ],
    },
    Logo {
        name: "rise",
        motion: Motion::Wipe,
        rows: &[
            "..........####",
            "......########",
            "..############",
            "..########..##",
            "..####.##...##",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            ".ooo..ooo..ooo",
            "oooo.oooo.oooo",
            "oooo.oooo.oooo",
            ".oo...oo...oo.",
        ],
    },
    Logo {
        name: "shadow",
        motion: Motion::Notes { soft: false, finish: Finish::Shadow },
        rows: &[
            "..############.",
            "..############d",
            "..############d",
            "..##ddd##ddd##d",
            "..##d..##d..##d",
            "..##d..##d..##d",
            "..##d..##d..##d",
            "..##d..##d..##d",
            "oooodoooodooood",
            "oooodoooodooood",
            "oooodoooodooood",
            "oooodoooodooood",
            ".dddd.dddd.dddd",
        ],
    },
    Logo {
        name: "double",
        motion: Motion::Wipe,
        rows: &[
            "..############",
            "..############",
            "..##...##...##",
            "..############",
            "..############",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            ".ooo..ooo..ooo",
            "oooo.oooo.oooo",
            "oooo.oooo.oooo",
            ".oo...oo...oo.",
        ],
    },
    Logo {
        name: "letter",
        motion: Motion::Wipe,
        rows: &[
            "..##.###..###.",
            "..############",
            "..###..###..##",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            ".ooo..ooo..ooo",
            "oooo.oooo.oooo",
            "oooo.oooo.oooo",
            ".oo...oo...oo.",
        ],
    },
    Logo {
        name: "sources",
        motion: Motion::Notes { soft: true, finish: Finish::Sources },
        rows: &[
            "..###########.",
            "..############",
            "..############",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            ".rrr..yyy..ggg",
            "rrrr.yyyy.gggg",
            "rrrr.yyyy.gggg",
            ".rr...yy...gg.",
        ],
    },
    Logo {
        name: "levels",
        motion: Motion::Wipe,
        rows: &[
            "..############",
            "..############",
            "..############",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "..##.oooo...##",
            "..##.oooo...##",
            "..##.oooo.oooo",
            "oooo......oooo",
            "oooo......oooo",
            "oooo..........",
        ],
    },
    Logo {
        name: "beam",
        motion: Motion::Wipe,
        rows: &[
            ".############",
            ".############",
            "...##..##..##",
            "...##..##..##",
            "...##..##..##",
            "...##..##..##",
            ".oooo..oo..oo",
            "ooooo.ooo.ooo",
            "oooo..oo..oo.",
            ".ddd..dd..dd.",
        ],
    },
    Logo {
        name: "slope",
        motion: Motion::Wipe,
        rows: &[
            ".......######",
            "...##########",
            ".########..##",
            ".##....##..##",
            ".##....##..##",
            ".##....##..##",
            "ooo...ooo..##",
            "oooo.oooo.ooo",
            "oooo.oooo.ooo",
            ".ddd..ddd.ddd",
        ],
    },
    Logo {
        name: "rails",
        motion: Motion::Wipe,
        rows: &[
            ".############",
            ".############",
            "...##..##..##",
            ".############",
            "...##..##..##",
            "...##..##..##",
            ".oooo..oo..oo",
            "ooooo.ooo.ooo",
            "oooo..oo..oo.",
            ".ddd..dd..dd.",
        ],
    },
    Logo {
        name: "arch",
        motion: Motion::Wipe,
        rows: &[
            "..##########.",
            ".############",
            ".##...##...##",
            ".##...##...##",
            ".##...##...##",
            ".##...##...##",
            "ooo..ooo..ooo",
            "oooo.oooo.ooo",
            "oooo.oooo.ooo",
            ".ddd..ddd.ddd",
        ],
    },
    Logo {
        name: "relief",
        motion: Motion::Wipe,
        rows: &[
            "..#########..",
            "..#ddd#ddd#d.",
            "..#d..#d..#d.",
            "..#d..#d..#d.",
            "..#d..#d..#d.",
            "..#d..#d..#d.",
            ".ood.ood.ood.",
            ".ood.ood.ood.",
            ".dd..dd..dd..",
        ],
    },
    Logo {
        name: "tall",
        motion: Motion::Wipe,
        rows: &[
            "..############",
            "..############",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "..##...##...##",
            "oooo.oooo.oooo",
            "oooo.oooo.oooo",
            "oooo.oooo.oooo",
            "oooo.oooo.oooo",
        ],
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logos_are_well_formed() {
        assert!(find(DEFAULT).is_some());
        for logo in LOGOS {
            assert!(
                logo.rows.iter().all(|row| row.len() == logo.width()),
                "{}",
                logo.name
            );
            assert_eq!(logo.lines().len(), logo.height());
            assert_eq!(names().filter(|name| *name == logo.name).count(), 1);
        }
    }

    #[test]
    fn animations_keep_their_size_and_end_on_the_logo() {
        for logo in LOGOS {
            let frames = logo.frames();
            assert!(
                frames.iter().all(|frame| frame.len() == logo.height()),
                "{}",
                logo.name
            );
            assert!(
                frames
                    .iter()
                    .flatten()
                    .all(|line| line.width() == logo.width())
            );
            assert_eq!(frames.last(), Some(&logo.lines()), "{}", logo.name);
            assert_eq!(
                logo.loop_frames().last(),
                Some(&logo.lines()),
                "{}",
                logo.name
            );
        }
    }
}
