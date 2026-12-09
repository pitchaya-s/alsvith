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

pub(super) async fn edit(
    terminal: &mut DefaultTerminal,
    text: String,
    command: Option<Vec<String>>,
    filename: &'static str,
    enhanced_keys: bool,
) -> Result<Result<String>> {
    window::release()
        .and_then(|()| execute!(io::stdout(), LeaveAlternateScreen))
        .context("suspend the terminal for the editor")?;
    disable_raw_mode()?;
    let result = crate::tui::external::edit(text, command, filename).await;
    enable_raw_mode()?;
    execute!(
        io::stdout(),
        EnterAlternateScreen,
        Clear(ClearType::All),
        MoveTo(0, 0),
    )
    .and_then(|()| window::claim(enhanced_keys))
    .context("return to the terminal from the editor")?;
    // A new full-screen buffer can paint from scratch without a cursor-position query.
    *terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    Ok(result)
}
