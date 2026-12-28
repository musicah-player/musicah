//! The terminal while the interface is open.

use std::io::{self, Stdout};

use crossterm::execute;
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

/// Restores terminal alternate screen and raw mode even on panic.
pub(super) struct TerminalGuard {
    pub(super) terminal: Terminal<CrosstermBackend<Stdout>>,
}

impl TerminalGuard {
    pub(super) fn enter() -> io::Result<Self> {
        // First of all the guard, so that a failure below is undone too.
        let mut guard = Self {
            terminal: Terminal::new(CrosstermBackend::new(io::stdout()))?,
        };
        terminal::enable_raw_mode()?;
        execute!(guard.terminal.backend_mut(), EnterAlternateScreen)?;
        Ok(guard)
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
        let _ = execute!(self.terminal.backend_mut(), LeaveAlternateScreen);
        let _ = self.terminal.show_cursor();
    }
}
