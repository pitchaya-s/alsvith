use std::{
    io::{self, IsTerminal, Write},
    path::PathBuf,
    sync::Arc,
};

use alsvith_local::{
    config::LoadedConfig,
    engine::{Engine, Options},
    session::SessionBundle,
    store::Store,
};
use anyhow::{Context, Result, ensure};
use uuid::Uuid;

pub(super) async fn export(store: &Store, id: Uuid, output: Option<PathBuf>) -> Result<()> {
    let bundle = store.session_bundle(id).await?;
    if let Some(path) = output {
        bundle.write_file(path).await?;
    } else {
        let data = bundle.encode()?;
        io::stdout().lock().write_all(&data)?;
    }
    Ok(())
}

pub(super) async fn import(
    store: Store,
    config: PathBuf,
    options: &Options,
    ask_key: bool,
    file: PathBuf,
    json: bool,
) -> Result<()> {
    let bundle = if file.as_os_str() == "-" {
        let stdin = io::stdin();
        ensure!(
            !stdin.is_terminal(),
            "pipe a conversation bundle or provide a file path"
        );
        tokio::task::spawn_blocking(move || SessionBundle::read(stdin.lock()))
            .await
            .context("conversation bundle reader stopped")??
    } else {
        SessionBundle::read_file(file).await?
    };
    let config = Arc::new(LoadedConfig::load(config)?);
    let receipt = Engine::import_session_into(
        config,
        store,
        options,
        crate::ephemeral_key(ask_key)?,
        bundle,
    )
    .await?;
    if json {
        println!("{}", serde_json::to_string(&receipt)?);
    } else {
        println!("{}", receipt.session_id);
    }
    Ok(())
}
