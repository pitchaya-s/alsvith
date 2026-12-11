mod bootstrap;
mod commands;
mod composer;
mod controller;
mod diff;
mod dropped;
mod entry;
pub(crate) mod external;
mod handoff;
mod keys;
mod onboarding;
mod picker;
mod pictures;
mod questionnaire;
mod rendered;
mod shell;
mod state;
mod status;
mod suggestions;
mod view;
pub(crate) mod window;

pub(crate) use bootstrap::configure;

use std::{io, time::Duration};

use alsvith_local::engine::{Engine, Options};
use anyhow::{Context, Result};
use crossterm::{
    cursor::MoveTo,
    event::{DisableMouseCapture, EnableMouseCapture, Event, EventStream},
    execute,
    terminal::{Clear, ClearType},
};
use futures_util::StreamExt;
use tokio::sync::mpsc;
use uuid::Uuid;

use controller::{Channels, Controller, TerminalAction};

/// The conversation the interface shows first.
pub(crate) enum Launch {
    New,
    /// The most recent conversation in the scope that the session list uses.
    Latest(Option<alsvith_local::config::ListScope>),
    Session(Uuid),
    /// The session list, for the user to choose from.
    Choose(Option<alsvith_local::config::ListScope>),
}

pub(crate) async fn run(
    engine: Engine,
    options: Options,
    ephemeral_key: bool,
    launch: Launch,
) -> Result<()> {
    let mut terminal = open_terminal(engine.config.settings.ui.enhanced_keys)?;
    let result = interact(&mut terminal, engine, options, ephemeral_key, launch).await;
    restore_terminal(result)
}

fn open_terminal(enhanced_keys: bool) -> Result<ratatui::DefaultTerminal> {
    let terminal = ratatui::try_init()?;
    let prepared = execute!(io::stdout(), Clear(ClearType::All), MoveTo(0, 0))
        .and_then(|()| window::claim(enhanced_keys));
    if let Err(error) = prepared {
        return restore_terminal(Err(error.into()));
    }
    Ok(terminal)
}

fn restore_terminal<T>(result: Result<T>) -> Result<T> {
    let release = window::release();
    let restored = ratatui::try_restore();
    let value = result?;
    release?;
    restored?;
    Ok(value)
}

async fn interact(
    terminal: &mut ratatui::DefaultTerminal,
    engine: Engine,
    options: Options,
    ephemeral_key: bool,
    launch: Launch,
) -> Result<()> {
    let (settled, mut changes) = mpsc::unbounded_channel();
    let (stream, mut deltas) = mpsc::channel(128);
    let mut app = Controller::new(engine, options, ephemeral_key, Channels { settled, stream });
    app.open_at_launch(launch).await?;
    let mut input = EventStream::new();
    let mut ticks = tokio::time::interval(Duration::from_millis(33));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut dimensions = terminal.size()?;
    let mut mouse = false;
    let mut dirty = true;
    let mut task_updates = tokio::time::interval(Duration::from_secs(1));
    task_updates.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let result = async { loop {
        tokio::select! {
            event = input.next() => match event {
                Some(Ok(event)) => {
                    match event {
                        Event::Key(key) => {
                            if app.key(key, dimensions.width, dimensions.height) { break Ok(()); }
                        }
                        Event::Mouse(event) => {
                            let Some(quit) = app.mouse(event) else { continue; };
                            if quit { break Ok(()); }
                        }
                        Event::Resize(width, height) => {
                            dimensions.width = width;
                            dimensions.height = height;
                        }
                        Event::Paste(text) => app.paste(&text),
                        Event::FocusGained => {
                            app.window_focused(true);
                            continue;
                        }
                        Event::FocusLost => {
                            app.window_focused(false);
                            continue;
                        }
                    }
                    match app.take_terminal_action() {
                        Some(TerminalAction::Copy(text)) => {
                            match external::copy(&mut io::stdout().lock(), &text) {
                                Ok(()) => app.clipboard_copied(),
                                Err(error) => app.set_notice(error.to_string()),
                            }
                        }
                        Some(TerminalAction::Edit { text, command, target }) => {
                            drop(input);
                            let keys = app.enhanced_keys();
                            let edit = external::edit(text, command, target.filename());
                            let edited = handoff::lend(terminal, keys, "the editor", edit).await?;
                            mouse = false;
                            input = EventStream::new();
                            dimensions = terminal.size()?;
                            app.finish_external_edit(target, edited);
                        }
                        Some(TerminalAction::Shell { command, argv, directory, pause, share }) => {
                            drop(input);
                            let keys = app.enhanced_keys();
                            let run = shell::run(&argv, &command, directory.as_deref(), pause, share);
                            let outcome = handoff::lend(terminal, keys, "the command", run).await?;
                            mouse = false;
                            input = EventStream::new();
                            dimensions = terminal.size()?;
                            app.finish_shell(&command, outcome);
                        }
                        Some(TerminalAction::ConnectProvider { config, data }) => {
                            if mouse {
                                execute!(io::stdout(), DisableMouseCapture)?;
                                mouse = false;
                            }
                            let result = bootstrap::connect(&config, &data, terminal, &mut input).await;
                            dimensions = terminal.size()?;
                            app.finish_provider_connection(result);
                        }
                        None => {}
                    }
                    dirty = true;
                }
                Some(Err(error)) => break Err(error).context("read terminal event"),
                None => break Ok(()),
            },
            Some(update) = changes.recv() => { dirty |= app.update(update); }
            Some(delta) = deltas.recv() => {
                // The channels can be polled in either order. Apply queued step
                // boundaries before showing the model's provisional output.
                for _ in 0..changes.len() {
                    if let Ok(update) = changes.try_recv() {
                        app.update(update);
                    }
                }
                app.streamed(delta);
                dirty = true;
            }
            _ = task_updates.tick() => {
                app.refresh_scoped_tasks();
                dirty |= app.refresh_status();
                dirty |= app.refresh_activity_picker();
            }
            _ = ticks.tick() => {
                app.refresh_activity();
                dirty |= app.expire_clipboard_toast();
                if mouse != app.mouse_enabled() {
                    mouse = app.mouse_enabled();
                    if mouse { execute!(io::stdout(), EnableMouseCapture)?; }
                    else { execute!(io::stdout(), DisableMouseCapture)?; }
                }
                if dirty {
                    terminal.draw(|frame| app.paint(frame))?;
                    if let Some(title) = app.changed_window_title() {
                        window::set_title(title)?;
                    }
                    dirty = false;
                }
            }
        }
    } }.await;
    app.cancel_all();
    if app.busy() > 0 || app.saving() {
        let _ = tokio::time::timeout(Duration::from_secs(6), async {
            while app.busy() > 0 || app.saving() {
                let Some(update) = changes.recv().await else {
                    break;
                };
                app.update(update);
            }
        })
        .await;
    }
    result
}
