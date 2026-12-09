use std::io;

use anyhow::{Context, Result};
use crossterm::{
    cursor::MoveTo,
    execute,
    terminal::{
        Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
        enable_raw_mode,
    },
};
use ratatui::{DefaultTerminal, Terminal, backend::CrosstermBackend};

use super::window;

/// Hands the real terminal to `work`, then takes it back and paints from scratch.
/// `purpose` names what the terminal was lent to, for an error on the way out or back.
pub(super) async fn lend<T>(
    terminal: &mut DefaultTerminal,
    enhanced_keys: bool,
    purpose: &str,
    work: impl Future<Output = T>,
) -> Result<T> {
    window::release()
        .and_then(|()| execute!(io::stdout(), LeaveAlternateScreen))
        .with_context(|| format!("suspend the terminal for {purpose}"))?;
    disable_raw_mode()?;
    let result = work.await;
    enable_raw_mode()?;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        Clear(ClearType::All),
        MoveTo(0, 0),
    )
    .and_then(|()| window::claim(enhanced_keys))
    .with_context(|| format!("return to the terminal from {purpose}"))?;
    // A new full-screen buffer can paint from scratch without a cursor-position query.
    *terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    Ok(result)
}
