//! The terminal modes the interface turns on, and what it tells the terminal about its
//! window: a title and requests for the user's attention.

use std::{
    io::{self, Write},
    sync::atomic::{AtomicBool, Ordering},
};

use crossterm::{
    cursor::Show,
    event::{
        DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
        EnableFocusChange, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute, queue,
    style::Print,
};

const SAVE_TITLE: &str = "\x1b[22;2t";
const RESTORE_TITLE: &str = "\x1b[23;2t";
/// Ends an operating system command. The bell character would also end one, but is kept
/// for audible alerts alone.
const END: &str = "\x1b\\";
const MAX_TEXT: usize = 200;

static CLAIMED: AtomicBool = AtomicBool::new(false);
static ENHANCED_KEYS: AtomicBool = AtomicBool::new(false);

/// Turn on reports of pasted text and window focus and save the window title. With
/// `enhanced_keys`, also ask for key reports that tell Shift+Enter from Enter. A terminal
/// ignores the requests it does not know. Call this on the screen the interface draws on,
/// because a terminal keeps key reporting separately for each screen.
pub(crate) fn claim(enhanced_keys: bool) -> io::Result<()> {
    let mut out = io::stdout().lock();
    CLAIMED.store(true, Ordering::SeqCst);
    queue!(
        out,
        EnableBracketedPaste,
        EnableFocusChange,
        Print(SAVE_TITLE)
    )?;
    if enhanced_keys {
        ENHANCED_KEYS.store(true, Ordering::SeqCst);
        queue!(
            out,
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
    }
    out.flush()
}

/// Hand back what `claim` and mouse capture changed and show the cursor. Does nothing when
/// the interface holds no terminal modes, so a crash handler may call it at any time.
pub(crate) fn release() -> io::Result<()> {
    if !CLAIMED.swap(false, Ordering::SeqCst) {
        return Ok(());
    }
    let mut out = io::stdout().lock();
    if ENHANCED_KEYS.swap(false, Ordering::SeqCst) {
        queue!(out, PopKeyboardEnhancementFlags)?;
    }
    execute!(
        out,
        DisableMouseCapture,
        DisableFocusChange,
        DisableBracketedPaste,
        Print(RESTORE_TITLE),
        Show
    )
}

pub(super) fn set_title(title: &str) -> io::Result<()> {
    let mut out = io::stdout().lock();
    write!(out, "\x1b]2;{}{END}", plain(title))?;
    out.flush()
}

/// How to reach a user whose terminal window is in the background.
#[derive(Clone, Copy)]
pub(super) enum Alert<'a> {
    /// A desktop notification with this text, in terminals that show one for OSC 9.
    Desktop(&'a str),
    Bell,
}

/// Send `alert` to the terminal. A failed write is left to the next draw, which reports it.
pub(super) fn alert(alert: Alert<'_>) {
    let mut out = io::stdout().lock();
    let _ = match alert {
        Alert::Desktop(text) => write!(out, "\x1b]9;{}{END}", plain(text)),
        Alert::Bell => out.write_all(b"\x07"),
    }
    .and_then(|()| out.flush());
}

/// One line of bounded text that cannot end or extend an escape sequence.
fn plain(text: &str) -> String {
    let line: String = text
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let line = line.trim();
    line[..line.floor_char_boundary(MAX_TEXT)].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_text_is_one_bounded_line_without_control_characters() {
        assert_eq!(
            plain(" Approve\x07 the\x1b]0;edit\nnow "),
            "Approve  the ]0;edit now"
        );
        let long = "é".repeat(MAX_TEXT);
        let clipped = plain(&long);
        assert!(clipped.len() <= MAX_TEXT && clipped.chars().all(|character| character == 'é'));
    }
}
