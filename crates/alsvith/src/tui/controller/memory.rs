use super::{Controller, Update};

impl Controller {
    pub(super) fn memory_notes(&mut self) {
        let engine = self.session().engine.clone();
        let tx = self.tx.settled.clone();
        let request = self.next_request();
        tokio::spawn(async move {
            let result = engine.recent_notes(50).await.map(|notes| {
                if notes.is_empty() {
                    return "No notes in this scope. Use /remember title | content to save one."
                        .into();
                }
                notes
                    .into_iter()
                    .map(|note| {
                        let end = note.text.floor_char_boundary(note.text.len().min(1000));
                        format!(
                            "{}\n{} · revision {}\n{}",
                            note.title,
                            note.id,
                            note.revision,
                            &note.text[..end]
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            });
            let _ = tx.send(Update::Source(request, "Local notes".into(), result));
        });
    }

    pub(super) fn memory_save(&mut self, input: &str) {
        let Some((title, text)) = input.split_once('|') else {
            self.set_notice("Use /remember title | content".into());
            return;
        };
        let (title, text) = (title.trim().to_owned(), text.trim().to_owned());
        let engine = self.session().engine.clone();
        let tx = self.tx.settled.clone();
        let request = self.next_request();
        tokio::spawn(async move {
            let result = engine
                .remember(&title, &text)
                .await
                .map(|id| format!("Saved {title}\n{id}"));
            let _ = tx.send(Update::Source(request, "Local notes".into(), result));
        });
    }
}
