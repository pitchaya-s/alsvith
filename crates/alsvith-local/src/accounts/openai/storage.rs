use super::{
    super::local::{MAX_HTTP_BODY, open_private, read_host_id},
    *,
};
use anyhow::bail;
use std::{
    fs::File,
    fs::TryLockError,
    io::{Read, Write},
};

impl Accounts {
    pub(super) fn read(&self, id: Uuid) -> Result<Record> {
        let path = self.directory.join(format!("{id}.json"));
        let mut data = String::new();
        let file = open_private(&path, false)?;
        file.take((MAX_HTTP_BODY + 1) as u64)
            .read_to_string(&mut data)?;
        ensure!(
            data.len() <= MAX_HTTP_BODY,
            "ChatGPT credential record exceeds size limit"
        );
        let record: Record = serde_json::from_str(&data)
            .map_err(|_| anyhow::anyhow!("invalid ChatGPT credential record"))?;
        ensure!(
            record.identity.id == id,
            "ChatGPT credential record does not match its registration"
        );
        Ok(record)
    }

    pub(super) fn save(&self, record: &Record) -> Result<()> {
        let dest = self.directory.join(format!("{}.json", record.identity.id));
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)?;
        serde_json::to_writer(&mut file, record)?;
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(dest)
            .context("save ChatGPT credential record")?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }

    pub(super) fn host_id(&self) -> Result<String> {
        let path = self.directory.join("host-id");
        if path.try_exists()? {
            return read_host_id(&path);
        }
        let id = format!("urn:uuid:{}", Uuid::new_v4());
        let mut staged = tempfile::NamedTempFile::new_in(&self.directory)?;
        write!(staged, "{id}")?;
        staged.as_file().sync_all()?;
        match staged.persist_noclobber(&path) {
            Ok(_) => {
                #[cfg(unix)]
                File::open(&self.directory)?.sync_all()?;
                Ok(id)
            }
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                read_host_id(&path)
            }
            Err(error) => Err(error).context("save ChatGPT host ID"),
        }
    }

    pub(super) async fn lock(&self, id: Uuid) -> Result<File> {
        let file = open_private(&self.directory.join(format!("{id}.lock")), true)?;
        for _ in 0..200 {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(TryLockError::WouldBlock) => {
                    tokio::time::sleep(Duration::from_millis(150)).await
                }
                Err(TryLockError::Error(error)) => {
                    return Err(error).context("lock ChatGPT credentials");
                }
            }
        }
        bail!("ChatGPT account is busy. Retry after the other operation finishes")
    }
}
