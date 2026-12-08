use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tempfile::{NamedTempFile, TempDir};
use uuid::Uuid;

use super::{Accounts, Registration, TOKEN_URL};
use crate::accounts::local::{open_private, valid_token};

const ADC_FILE: &str = "application_default_credentials.json";
const MAX_JSON_BYTES: u64 = 64 * 1024;

#[derive(Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct DesktopClient {
    client_id: String,
    client_secret: String,
}

// Only these fields are copied to the refresh subprocess. In particular, no quota
// project, cached bearer token, alternate endpoint, or credential source is copied.
#[derive(Deserialize, Serialize)]
pub(super) struct Adc {
    #[serde(rename = "type")]
    kind: CredentialType,
    #[serde(flatten)]
    client: DesktopClient,
    refresh_token: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum CredentialType {
    AuthorizedUser,
}

#[derive(Deserialize, Serialize)]
pub(super) struct Record {
    pub(super) quota_project: String,
    pub(super) adc: Adc,
}

impl Accounts {
    pub fn list(&self) -> Result<Vec<Registration>> {
        let mut accounts = Vec::new();
        for entry in fs::read_dir(&self.directory)? {
            let name = entry?.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|name| name.strip_suffix(".json"))
                .and_then(|id| Uuid::parse_str(id).ok())
            else {
                continue;
            };
            let record = self.read(id)?;
            accounts.push(Registration {
                id,
                quota_project: record.quota_project,
            });
        }
        accounts.sort_by_key(|registration| registration.id);
        Ok(accounts)
    }

    /// Delete the local registration and its ADC.
    pub fn remove(&self, id: Uuid) -> Result<()> {
        fs::remove_file(self.record_path(id)).context("remove local Google connection")?;
        self.sync_directory()
    }

    pub(super) fn sdk_directory(&self) -> Result<TempDir> {
        let mut builder = tempfile::Builder::new();
        builder.prefix(".gcloud-");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        builder
            .tempdir_in(&self.directory)
            .context("create private gcloud configuration")
    }

    pub(super) fn read(&self, id: Uuid) -> Result<Record> {
        let file = open_private(&self.record_path(id), false)
            .context("Google connection is unavailable. Sign in again")?;
        let record: Record = read_json(file).context("read Google connection")?;
        validate_project_id(&record.quota_project)?;
        record.adc.validate()?;
        Ok(record)
    }

    pub(super) fn save(&self, quota_project: &str, adc: Adc) -> Result<Uuid> {
        let id = Uuid::new_v4();
        let record = Record {
            quota_project: quota_project.to_owned(),
            adc,
        };
        let staged = stage_json(&self.directory, &record)?;
        staged.as_file().sync_all()?;
        staged
            .persist_noclobber(self.record_path(id))
            .context("save Google connection")?;
        self.sync_directory()?;
        Ok(id)
    }

    fn record_path(&self, id: Uuid) -> PathBuf {
        self.directory.join(format!("{id}.json"))
    }

    fn sync_directory(&self) -> Result<()> {
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}

impl DesktopClient {
    pub(super) fn read(path: &Path) -> Result<Self> {
        #[derive(Deserialize)]
        struct InstalledClient {
            installed: DesktopClient,
        }

        let metadata = path
            .metadata()
            .context("inspect supplied Google Desktop client JSON")?;
        ensure!(
            metadata.is_file(),
            "Google Desktop client JSON must be a regular file"
        );
        let file = File::open(path).context("open supplied Google Desktop client JSON")?;
        let client = read_json::<InstalledClient>(file)
            .context("read supplied Google Desktop client JSON")?
            .installed;
        client.validate()?;
        Ok(client)
    }

    pub(super) fn stage(&self, directory: &Path) -> Result<NamedTempFile> {
        // Pass known Google endpoints even if the supplied file contained extra fields.
        stage_json(
            directory,
            &serde_json::json!({
                "installed": {
                    "client_id": self.client_id,
                    "client_secret": self.client_secret,
                    "auth_uri": "https://accounts.google.com/o/oauth2/auth",
                    "token_uri": TOKEN_URL,
                    "redirect_uris": ["http://localhost"],
                }
            }),
        )
    }

    fn validate(&self) -> Result<()> {
        let valid_id = self
            .client_id
            .strip_suffix(".apps.googleusercontent.com")
            .is_some_and(|prefix| {
                !prefix.is_empty()
                    && prefix
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            });
        ensure!(
            valid_id && valid_token(&self.client_secret),
            "invalid Google Desktop OAuth client"
        );
        Ok(())
    }
}

impl Adc {
    pub(super) fn from_login(directory: &Path, client: &DesktopClient) -> Result<Self> {
        let file = open_private(&directory.join(ADC_FILE), false)
            .context("gcloud did not create private Application Default Credentials")?;
        let adc: Self = read_json(file)
            .context("gcloud did not create user Application Default Credentials")?;
        adc.validate()?;
        ensure!(
            adc.client == *client,
            "gcloud ADC does not match the supplied Google Desktop client"
        );
        Ok(adc)
    }

    pub(super) fn stage(&self, directory: &Path) -> Result<PathBuf> {
        // Use a distinct path so Google's ADC loader treats a missing explicit
        // credential as an error instead of falling through to metadata ADC.
        let path = directory.join("registered-adc.json");
        stage_json(directory, self)?
            .persist_noclobber(&path)
            .context("stage private Google ADC")?;
        Ok(path)
    }

    fn validate(&self) -> Result<()> {
        self.client.validate()?;
        ensure!(
            valid_token(&self.refresh_token),
            "Google ADC did not contain a valid refresh token"
        );
        Ok(())
    }
}

pub(super) fn validate_project_id(project: &str) -> Result<()> {
    ensure!(
        (6..=30).contains(&project.len())
            && project.as_bytes()[0].is_ascii_lowercase()
            && !project.ends_with('-')
            && project
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'),
        "Google quota project must be a Google Cloud project ID (6–30 lowercase letters, digits or hyphens)"
    );
    Ok(())
}

fn read_json<T: DeserializeOwned>(file: File) -> Result<T> {
    let mut contents = Vec::new();
    file.take(MAX_JSON_BYTES + 1).read_to_end(&mut contents)?;
    ensure!(
        contents.len() as u64 <= MAX_JSON_BYTES,
        "Google credential JSON exceeds the size limit"
    );
    serde_json::from_slice(&contents)
        .map_err(|_| anyhow::anyhow!("unexpected Google credential JSON format"))
}

fn stage_json(directory: &Path, value: &impl Serialize) -> Result<NamedTempFile> {
    let mut staged = NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut staged, value)?;
    staged.flush()?;
    Ok(staged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn registration_uses_only_client_bound_user_adc() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let accounts = Accounts::open(&directory.path().join("accounts"))?;
        let client = DesktopClient {
            client_id: "12345-fixture.apps.googleusercontent.com".into(),
            client_secret: "local-fixture-client-secret".into(),
        };
        let login = accounts.sdk_directory()?;
        let mut fixture = serde_json::json!({
            "type": "authorized_user",
            "client_id": client.client_id,
            "client_secret": client.client_secret,
            "refresh_token": "local-fixture-refresh-token",
            "quota_project_id": "ambient-project",
            "token_uri": "https://invalid.example/token",
        });
        let adc_path = login.path().join(ADC_FILE);
        let write_fixture = |fixture: &serde_json::Value| -> Result<()> {
            stage_json(login.path(), fixture)?.persist(&adc_path)?;
            Ok(())
        };

        fixture["type"] = "service_account".into();
        write_fixture(&fixture)?;
        assert!(Adc::from_login(login.path(), &client).is_err());
        fixture["type"] = "authorized_user".into();
        fixture["client_id"] = "other-client.apps.googleusercontent.com".into();
        write_fixture(&fixture)?;
        assert!(Adc::from_login(login.path(), &client).is_err());
        fixture["client_id"] = client.client_id.clone().into();
        write_fixture(&fixture)?;

        let adc = Adc::from_login(login.path(), &client)?;
        let id = accounts.save("chosen-project", adc)?;
        let registration = Registration {
            id,
            quota_project: "chosen-project".into(),
        };
        assert_eq!(accounts.list()?, [registration]);
        let connection = accounts.connect(id)?;
        assert_eq!(connection.id(), id);
        assert_eq!(connection.quota_project(), "chosen-project");

        let refresh = accounts.sdk_directory()?;
        let staged = accounts.read(id)?.adc.stage(refresh.path())?;
        assert!(staged.starts_with(refresh.path()));
        assert!(!refresh.path().join(ADC_FILE).exists());
        let staged: serde_json::Value = read_json(open_private(&staged, false)?)?;
        assert_eq!(staged["type"], "authorized_user");
        assert_eq!(staged["client_id"], client.client_id);
        assert!(staged.get("quota_project_id").is_none());
        assert!(staged.get("token_uri").is_none());

        accounts.remove(id)?;
        assert!(accounts.list()?.is_empty());
        assert!(connection.access_token().await.is_err());
        Ok(())
    }
}
