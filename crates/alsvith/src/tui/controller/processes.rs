//! `/processes` and `/stop-process`: the commands the model left running.

use anyhow::Result;
use uuid::Uuid;

use super::{Controller, Page, Update};
use crate::safe_text;

/// The most recent lines of each process that `/processes` shows.
const SHOWN_LINES: usize = 40;

impl Controller {
    pub(super) fn open_processes(&mut self) {
        let processes = self.session().engine.background_processes();
        if processes.is_empty() {
            return self.set_notice(
                "The model has not started background processes in this conversation".into(),
            );
        }
        let mut body = String::new();
        for process in &processes {
            let state = match &process.ended {
                Some(how) => format!("{how} after {}", elapsed(process.elapsed)),
                None => format!("running for {}", elapsed(process.elapsed)),
            };
            body.push_str(&format!(
                "Process {} · {state}\n{}\n",
                process.number, process.command
            ));
            let lines: Vec<&str> = process.output.lines().collect();
            let shown = &lines[lines.len().saturating_sub(SHOWN_LINES)..];
            if lines.len() > shown.len() {
                body.push_str(&format!("[{} earlier lines]\n", lines.len() - shown.len()));
            }
            for line in shown {
                body.push_str(&format!("  {line}\n"));
            }
            body.push('\n');
        }
        body.push_str("Use /stop-process NUMBER or /stop-process all to stop them.");
        let running = processes
            .iter()
            .filter(|process| process.ended.is_none())
            .count();
        self.set_page(Some(Page::Detail {
            title: format!("Background processes · {running} running"),
            body: safe_text(&body),
            scroll: 0,
            diff: false,
        }));
    }

    pub(super) fn stop_processes(&mut self, argument: &str) {
        let engine = self.session().engine.clone();
        let numbers: Vec<u32> = match argument.trim() {
            "all" => engine
                .background_processes()
                .into_iter()
                .filter(|process| process.ended.is_none())
                .map(|process| process.number)
                .collect(),
            text => match text.parse() {
                Ok(number) => vec![number],
                Err(_) => {
                    return self.set_notice("Use /stop-process NUMBER or /stop-process all".into());
                }
            },
        };
        if numbers.is_empty() {
            return self.set_notice("No background process is running".into());
        }
        let view = self.current;
        let tx = self.tx.settled.clone();
        self.set_notice("Stopping".into());
        tokio::spawn(async move {
            let mut results = Vec::new();
            for number in numbers {
                let result = engine.stop_background_process(number).await;
                results.push(result.map(|_| number));
            }
            let _ = tx.send(Update::ProcessesStopped(view, results));
        });
    }

    /// Report stopped processes. Returns whether the shown conversation changed.
    pub(super) fn processes_stopped(&mut self, view: Uuid, results: Vec<Result<u32>>) -> bool {
        let Some(session) = self.sessions.get_mut(&view) else {
            return false;
        };
        let mut stopped = Vec::new();
        let mut errors = Vec::new();
        for result in results {
            match result {
                Ok(number) => stopped.push(number.to_string()),
                Err(error) => errors.push(format!("{error:#}")),
            }
        }
        let mut notice = match stopped.len() {
            0 => String::new(),
            1 => format!("Stopped process {}", stopped[0]),
            _ => format!("Stopped processes {}", stopped.join(", ")),
        };
        if !errors.is_empty() {
            if !notice.is_empty() {
                notice.push_str(" · ");
            }
            notice.push_str(&errors.join(" · "));
        }
        session.notice = safe_text(&notice);
        view == self.current
    }
}

/// `45 seconds`, `3 minutes` or `2 hours`.
fn elapsed(duration: std::time::Duration) -> String {
    match duration.as_secs() {
        1 => "1 second".into(),
        seconds @ 0..=119 => format!("{seconds} seconds"),
        seconds @ 120..=7199 => format!("{} minutes", seconds / 60),
        seconds => format!("{} hours", seconds / 3600),
    }
}
