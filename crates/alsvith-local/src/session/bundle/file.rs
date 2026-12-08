use std::{
    fs::File,
    io::{BufReader, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};

use super::{MAX_BUNDLE_BYTES, SessionBundle};

impl SessionBundle {
    pub async fn read_file(path: PathBuf) -> Result<Self> {
        tokio::task::spawn_blocking(move || {
            let input = open_regular_file(&path)
                .with_context(|| format!("open conversation bundle {}", path.display()))?;
            Self::read(BufReader::new(input))
        })
        .await
        .context("conversation bundle reader stopped")?
    }

    pub async fn write_file(self, path: PathBuf) -> Result<usize> {
        tokio::task::spawn_blocking(move || {
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let data = self.encode()?;
            let mut staged = tempfile::NamedTempFile::new_in(parent)
                .with_context(|| format!("stage a conversation bundle in {}", parent.display()))?;
            staged
                .write_all(&data)
                .context("write conversation bundle")?;
            staged
                .as_file()
                .sync_all()
                .context("sync conversation bundle")?;
            staged
                .persist_noclobber(&path)
                .with_context(|| format!("create {} as a new file", path.display()))?;
            #[cfg(unix)]
            File::open(parent)
                .and_then(|directory| directory.sync_all())
                .with_context(|| {
                    format!("saved {} but could not sync its directory", path.display())
                })?;
            Ok(self.turn_count())
        })
        .await
        .context("conversation bundle writer stopped")?
    }
}

fn open_regular_file(path: &Path) -> Result<File> {
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open};
        File::from(open(
            path,
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::empty(),
        )?)
    };
    #[cfg(not(unix))]
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file(),
        "choose a regular conversation bundle file"
    );
    ensure!(
        metadata.len() <= MAX_BUNDLE_BYTES as u64,
        "conversation bundle exceeds 64 MiB"
    );
    Ok(file)
}
