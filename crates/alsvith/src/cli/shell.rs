//! Completion scripts and manual pages generated from the command definitions.

use std::{
    fs,
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use clap::Command;
use clap_complete::Shell;
use clap_mangen::Man;

use crate::safe_text;

/// Print a completion script for `shell`.
pub(crate) fn completions(mut command: Command, shell: Shell) -> Result<()> {
    let name = command.get_name().to_owned();
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut command, name, &mut script);
    print(&script)
}

/// Print the page for the main command, or write one page per command into `directory`.
pub(crate) fn manual(command: Command, directory: Option<PathBuf>) -> Result<()> {
    // The pages describe the commands themselves, so `help` gets no page of its own.
    let mut command = command.disable_help_subcommand(true);
    command.build();
    let Some(directory) = directory else {
        let mut page = Vec::new();
        page_for(command).render(&mut page)?;
        return print(&page);
    };
    fs::create_dir_all(&directory)
        .with_context(|| format!("create manual directory {}", directory.display()))?;
    let pages = write_pages(&command, &directory)
        .with_context(|| format!("write manual pages to {}", directory.display()))?;
    println!(
        "Wrote {pages} manual pages to {}",
        safe_text(&directory.display().to_string())
    );
    Ok(())
}

fn write_pages(command: &Command, directory: &Path) -> io::Result<usize> {
    let mut pages = 1;
    for child in command
        .get_subcommands()
        .filter(|child| !child.is_hide_set())
    {
        pages += write_pages(child, directory)?;
    }
    page_for(command.clone()).generate_to(directory)?;
    Ok(pages)
}

fn page_for(command: Command) -> Man {
    Man::new(command).source("Alsvith")
}

/// Write generated text. A reader that stops early, such as `head`, is not an error.
fn print(text: &[u8]) -> Result<()> {
    let mut output = io::stdout().lock();
    match output.write_all(text).and_then(|()| output.flush()) {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => Err(error.into()),
        _ => Ok(()),
    }
}
