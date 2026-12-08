//! What this executable is, for `--version`, `doctor` and crash reports.

use std::{
    io,
    panic::{self, PanicHookInfo},
    sync::atomic::{AtomicBool, Ordering},
};

use crossterm::{
    cursor::Show,
    event::{DisableBracketedPaste, DisableMouseCapture},
    execute,
    terminal::disable_raw_mode,
};

/// The release, source commit and target, such as `0.1.0 (1a2b3c4d5e6f, x86_64-unknown-linux-gnu)`.
pub(crate) const VERSION: &str = version();

static FULL_SCREEN: AtomicBool = AtomicBool::new(false);

const fn version() -> &'static str {
    if env!("ALSVITH_BUILD_COMMIT").is_empty() {
        concat!(
            env!("CARGO_PKG_VERSION"),
            " (",
            env!("ALSVITH_BUILD_TARGET"),
            ")"
        )
    } else {
        concat!(
            env!("CARGO_PKG_VERSION"),
            " (",
            env!("ALSVITH_BUILD_COMMIT"),
            ", ",
            env!("ALSVITH_BUILD_TARGET"),
            ")"
        )
    }
}

/// Record whether the terminal interface owns the screen, so a crash can hand it back.
pub(crate) fn full_screen(active: bool) {
    FULL_SCREEN.store(active, Ordering::SeqCst);
}

/// After a crash, release the terminal modes the interface set and say how to report it.
///
/// The terminal library's own hook leaves raw mode and the alternate screen. Mouse reporting
/// and bracketed paste would otherwise outlive the process and garble the shell.
pub(crate) fn report_crashes() {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info: &PanicHookInfo<'_>| {
        // A prompt outside the full-screen interface can also hold the terminal in raw mode.
        let _ = disable_raw_mode();
        if FULL_SCREEN.swap(false, Ordering::SeqCst) {
            let _ = execute!(
                io::stdout(),
                DisableMouseCapture,
                DisableBracketedPaste,
                Show
            );
        }
        if closed_pipe(info) {
            // The reader went away, as with `alsvth sessions list | head`. Rust ignores
            // SIGPIPE, so end the way the signal would have, without a crash report.
            std::process::exit(128 + 13);
        }
        previous(info);
        eprintln!(
            "\nalsvth {VERSION} hit an internal error. Please report the message above with this version."
        );
    }));
}

/// Whether a print macro failed because standard output or standard error was closed.
fn closed_pipe(info: &PanicHookInfo<'_>) -> bool {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<String>()
        .map(String::as_str)
        .or_else(|| payload.downcast_ref::<&str>().copied())
        .unwrap_or_default();
    message.starts_with("failed printing to std") && message.contains("Broken pipe")
}
