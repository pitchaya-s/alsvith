use std::{
    fs,
    io::{Read, Write},
};

use anyhow::{Context, Result, ensure};
use uuid::Uuid;

use super::Accounts;
use crate::accounts::local::{open_private, valid_token};

impl Accounts {
    pub fn list(&self) -> Result<Vec<Uuid>> {
        let mut accounts = Vec::new();
        for entry in fs::read_dir(self.directory.as_path())? {
            if let Some(id) = entry?
                .file_name()
                .to_str()
                .and_then(|name| name.strip_suffix(".key"))
                .and_then(|value| Uuid::parse_str(value).ok())
            {
                accounts.push(id);
            }
        }
        accounts.sort();
        Ok(accounts)
    }

    pub fn remove(&self, id: Uuid) -> Result<()> {
        fs::remove_file(self.directory.join(format!("{id}.key")))
            .context("remove local OpenRouter connection")
    }

    pub(super) fn read_key(&self, id: Uuid) -> Result<String> {
        let mut key = String::new();
        open_private(&self.directory.join(format!("{id}.key")), false)
            .context("OpenRouter connection is unavailable. Run alsvth auth login openrouter")?
            .take(4097)
            .read_to_string(&mut key)?;
        validate_key(&key)?;
        Ok(key)
    }

    pub(super) fn save_key(&self, key: &str) -> Result<Uuid> {
        validate_key(key)?;
        let id = Uuid::new_v4();
        let mut staged = tempfile::NamedTempFile::new_in(self.directory.as_path())?;
        staged.write_all(key.as_bytes())?;
        staged.as_file().sync_all()?;
        staged
            .persist_noclobber(self.directory.join(format!("{id}.key")))
            .context("save OpenRouter connection")?;
        #[cfg(unix)]
        fs::File::open(self.directory.as_path())?.sync_all()?;
        Ok(id)
    }
}

fn validate_key(key: &str) -> Result<()> {
    ensure!(
        key.starts_with("sk-or-") && key.len() <= 4096 && valid_token(key),
        "OpenRouter returned an invalid inference key"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_connection_invalidates_existing_adapter() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let accounts = Accounts::open(&temp.path().join("data"))?;
        let id = accounts.save_key("sk-or-fixture")?;
        let connection = accounts.connect(id)?;
        assert_eq!(accounts.list()?, [id]);
        assert_eq!(connection.access_token()?, "sk-or-fixture");
        accounts.remove(id)?;
        assert!(connection.access_token().is_err());
        Ok(())
    }
}
