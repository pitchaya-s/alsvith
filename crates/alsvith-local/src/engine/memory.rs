use std::collections::BTreeSet;

use anyhow::Result;
use uuid::Uuid;

use crate::{
    config::{ContextSource, MemoryPolicy},
    store::MemoryEntry,
};

use super::Engine;

impl Engine {
    pub async fn notes(&self) -> Result<Vec<MemoryEntry>> {
        self.store.memory_list(&self.scope).await
    }

    pub async fn recent_notes(&self, limit: u16) -> Result<Vec<MemoryEntry>> {
        self.store.recent_memory(&self.scope, limit).await
    }

    pub async fn remember(&self, title: &str, contents: &str) -> Result<Uuid> {
        self.store.memory_save(&self.scope, title, contents).await
    }

    pub async fn edit_note(&self, id: Uuid, title: &str, contents: &str) -> Result<()> {
        self.store
            .memory_edit(&self.scope, id, title, contents)
            .await
    }

    pub async fn forget(&self, id: Uuid) -> Result<()> {
        self.store.memory_delete(&self.scope, id).await
    }

    pub(super) async fn relevant_memory(&self, prompt: &str) -> Result<String> {
        if self.agent.memory != MemoryPolicy::Relevant
            || !self.agent.context.sources.contains(&ContextSource::Memory)
        {
            return Ok(String::new());
        }
        let terms: BTreeSet<_> = words(prompt).take(100).map(str::to_lowercase).collect();
        if terms.is_empty() {
            return Ok(String::new());
        }
        let mut text = String::new();
        for note in self
            .recent_notes(200)
            .await?
            .into_iter()
            .filter(|note| words(&note.title).any(|word| terms.contains(&word.to_lowercase())))
            .take(4)
        {
            let end = note.text.floor_char_boundary(note.text.len().min(1_600));
            text.push_str(&format!(
                "\n[local note {}] {}\n{}\n",
                note.id,
                note.title,
                &note.text[..end]
            ));
        }
        Ok(text)
    }
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| word.chars().count() >= 4)
}
