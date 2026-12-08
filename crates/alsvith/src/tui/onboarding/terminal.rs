//! Adapts the active terminal and input stream for setup dialogs.

use anyhow::{Context, Result};
use crossterm::event::{Event, EventStream};
use futures_util::StreamExt;
use ratatui::{DefaultTerminal, Frame};

use crate::setup::dialog::Cancelled;

use super::input;

pub(super) struct Session<'a> {
    pub(super) events: &'a mut EventStream,
    pub(super) terminal: &'a mut DefaultTerminal,
}

impl Session<'_> {
    pub(super) async fn event(&mut self) -> Result<Event> {
        let Some(event) = self.events.next().await else {
            return Err(Cancelled.into());
        };
        let event = event.context("read setup input")?;
        if input::cancelled(&event) {
            return Err(Cancelled.into());
        }
        Ok(event)
    }

    pub(super) fn draw(&mut self, render: impl FnOnce(&mut Frame<'_>)) -> Result<()> {
        self.terminal
            .draw(render)
            .context("draw the setup screen")?;
        Ok(())
    }

    pub(super) fn copy(&mut self, url: &str) -> Result<()> {
        crate::tui::external::copy(self.terminal.backend_mut(), url)
    }
}
