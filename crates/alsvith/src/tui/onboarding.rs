mod input;
mod render;
mod terminal;

use std::future::Future;

use alsvith_local::config::{OnboardingSettings, Theme, Ui};
use anyhow::{Result, ensure};
use crossterm::event::{Event, EventStream, KeyCode};
use ratatui::DefaultTerminal;

use crate::setup::dialog::{Choice, Dialog};

use self::{
    input::{Edit, Picker, Scroll, control, pressed},
    render::Appearance,
    terminal::Session,
};

pub(super) struct Onboarding<'a> {
    session: Session<'a>,
    appearance: Appearance,
}

impl<'a> Onboarding<'a> {
    pub(super) fn new(
        terminal: &'a mut DefaultTerminal,
        events: &'a mut EventStream,
        ui: &Ui,
        theme: Option<&Theme>,
    ) -> Self {
        Self {
            session: Session { terminal, events },
            appearance: Appearance::new(ui, theme),
        }
    }
}

impl Dialog for Onboarding<'_> {
    fn presentation(&self) -> &OnboardingSettings {
        &self.appearance.settings
    }

    async fn choose(&mut self, title: &str, choices: &[Choice], selected: usize) -> Result<usize> {
        ensure!(!choices.is_empty(), "setup choice has no options");
        let mut picker = Picker::new(choices, selected);
        loop {
            self.session
                .draw(|frame| self.appearance.choose(frame, title, &picker))?;
            if let Some(index) = picker.handle(self.session.event().await?) {
                return Ok(index);
            }
        }
    }

    async fn text(&mut self, title: &str, default: Option<&str>, secret: bool) -> Result<String> {
        let mut editor = Edit::default();
        loop {
            self.session
                .draw(|frame| self.appearance.text(frame, title, default, secret, &editor))?;
            let event = self.session.event().await?;
            if pressed(&event, KeyCode::Enter) {
                return Ok(if editor.value().is_empty() {
                    default.unwrap_or_default().to_owned()
                } else {
                    editor.into_value()
                });
            }
            editor.handle(event);
        }
    }

    async fn wait<T>(
        &mut self,
        title: &str,
        detail: &str,
        future: impl Future<Output = Result<T>>,
    ) -> Result<T> {
        let mut scroll = Scroll::default();
        let link = standalone_url(detail);
        let mut copied = None;
        tokio::pin!(future);
        loop {
            let mut visible = 0;
            let mut total = 0;
            self.session.draw(|frame| {
                (visible, total) =
                    self.appearance
                        .wait(frame, title, detail, scroll.offset, link, copied);
            })?;
            scroll.fit(visible, total);
            tokio::select! {
                result = &mut future => return result,
                event = self.session.event() => {
                    if let Event::Key(key) = event? {
                        if let Some(url) = link.filter(|_| control(key, 'y')) {
                            copied = Some(self.session.copy(url).is_ok());
                        } else {
                            scroll.handle(key);
                        }
                    }
                }
            }
        }
    }
}

fn standalone_url(detail: &str) -> Option<&str> {
    let mut links = detail.lines().map(str::trim).filter(|line| {
        (line.starts_with("https://") || line.starts_with("http://"))
            && !line.contains(char::is_whitespace)
            && crate::safe_text(line) == *line
    });
    let link = links.next()?;
    links.next().is_none().then_some(link)
}
