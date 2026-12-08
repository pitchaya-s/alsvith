use anyhow::Result;
use clap::Subcommand;
use uuid::Uuid;

use alsvith_local::engine::Engine;

use crate::safe_text;

#[derive(Subcommand)]
pub(crate) enum Command {
    List,
    Show {
        id: Uuid,
    },
    Save {
        title: String,
        text: String,
    },
    Edit {
        id: Uuid,
        title: String,
        text: String,
    },
    Remove {
        id: Uuid,
    },
}

pub(crate) async fn run(engine: &Engine, command: Command) -> Result<()> {
    match command {
        Command::List => {
            for note in engine.notes().await? {
                println!("{} {}", note.id, safe_text(&note.title));
            }
        }
        Command::Show { id } => {
            let note = engine
                .notes()
                .await?
                .into_iter()
                .find(|note| note.id == id)
                .ok_or_else(|| anyhow::anyhow!("memory entry {id} does not exist in this scope"))?;
            println!("{}\n{}", safe_text(&note.title), safe_text(&note.text));
        }
        Command::Save { title, text } => println!("{}", engine.remember(&title, &text).await?),
        Command::Edit { id, title, text } => engine.edit_note(id, &title, &text).await?,
        Command::Remove { id } => engine.forget(id).await?,
    }
    Ok(())
}
