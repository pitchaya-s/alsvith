//! Installs, updates and removes the plugins kept beside the configuration.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail, ensure};
use uuid::Uuid;

use crate::config::{LoadedConfig, PLUGIN_DIRECTORY, PLUGIN_FILE, Plugin, validate_id};

/// The most files and bytes a plugin copied from a directory may hold.
const MAX_COPIED_ENTRIES: usize = 4096;
const MAX_COPIED_BYTES: u64 = 64 * 1024 * 1024;

/// Where a plugin comes from.
pub enum Source<'a> {
    Directory(&'a Path),
    Git {
        url: &'a str,
        reference: Option<&'a str>,
    },
}

impl<'a> Source<'a> {
    /// A local directory when `text` names one, and otherwise a Git URL.
    pub fn parse(text: &'a str, reference: Option<&'a str>) -> Result<Self> {
        let path = Path::new(text);
        if path.is_dir() {
            ensure!(
                reference.is_none(),
                "a branch or tag applies to a Git source"
            );
            return Ok(Self::Directory(path));
        }
        ensure!(
            ["https://", "http://", "ssh://", "git@", "file://"]
                .iter()
                .any(|scheme| text.starts_with(scheme))
                && !text.chars().any(|c| c.is_whitespace() || c.is_control()),
            "{text:?} is neither a plugin directory nor a Git URL"
        );
        if let Some(reference) = reference {
            ensure!(
                !reference.is_empty()
                    && !reference.starts_with('-')
                    && reference
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"._-/".contains(&byte)),
                "invalid branch or tag {reference:?}"
            );
        }
        Ok(Self::Git {
            url: text,
            reference,
        })
    }

    /// The name a plugin takes from its directory or repository.
    fn name(&self) -> Option<String> {
        let last = match self {
            Self::Directory(path) => path.canonicalize().ok()?.file_name()?.to_str()?.to_owned(),
            Self::Git { url, .. } => url
                .trim_end_matches('/')
                .rsplit(['/', ':'])
                .next()?
                .trim_end_matches(".git")
                .to_owned(),
        };
        validate_id(&last).is_ok().then_some(last)
    }
}

/// The directory that holds installed plugins for the configuration at `config`.
pub fn directory(config: &Path) -> Result<PathBuf> {
    let config = config
        .canonicalize()
        .or_else(|_| std::path::absolute(config))?;
    Ok(config
        .parent()
        .context("configuration has no parent directory")?
        .join(PLUGIN_DIRECTORY))
}

/// Installs a plugin and checks that the configuration still loads with it.
pub fn install(config: &Path, source: &Source<'_>, name: Option<&str>) -> Result<Plugin> {
    LoadedConfig::load(config.to_owned())
        .context("fix the configuration before adding a plugin")?;
    let name = match name {
        Some(name) => name.to_owned(),
        None => source.name().context("choose a plugin name with --name")?,
    };
    validate_id(&name).context("a plugin name has letters, digits, '-' and '_'")?;
    let root = directory(config)?;
    let target = root.join(&name);
    ensure!(
        !target.try_exists()?,
        "a plugin named {name} is already installed"
    );
    fs::create_dir_all(&root).with_context(|| format!("create {}", root.display()))?;
    // A hidden directory is not loaded, so a partial copy never takes effect.
    let staging = root.join(format!(".{name}-{}", Uuid::new_v4()));
    let fetched = match source {
        Source::Directory(path) => copy_tree(path, &staging, &mut Budget::default()),
        Source::Git { url, reference } => clone(url, *reference, &staging),
    };
    let placed = fetched.and_then(|()| {
        ensure!(
            staging.join(PLUGIN_FILE).is_file(),
            "the source has no {PLUGIN_FILE}"
        );
        fs::rename(&staging, &target).context("move the plugin into place")
    });
    if let Err(error) = placed {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    match loaded_plugin(config, &name) {
        Ok(plugin) => Ok(plugin),
        Err(error) => {
            let _ = fs::remove_dir_all(&target);
            Err(error.context(format!("{name} was not installed")))
        }
    }
}

/// What updating one plugin did.
pub enum Update {
    Current,
    Updated { from: String, to: String },
    NotFromGit,
}

/// Fetches the newest commit of an installed plugin that came from Git. The previous commit
/// comes back when the configuration does not load with the new one.
pub fn update(config: &Path, name: &str) -> Result<Update> {
    validate_id(name)?;
    let root = directory(config)?.join(name);
    ensure!(
        root.join(PLUGIN_FILE).is_file(),
        "no installed plugin is named {name}"
    );
    if !root.join(".git").exists() {
        return Ok(Update::NotFromGit);
    }
    let from = git(&root, &["rev-parse", "HEAD"])?;
    git(&root, &["pull", "--ff-only", "--quiet"])?;
    let to = git(&root, &["rev-parse", "HEAD"])?;
    if from == to {
        return Ok(Update::Current);
    }
    if let Err(error) = loaded_plugin(config, name) {
        git(&root, &["reset", "--hard", "--quiet", &from])?;
        return Err(error.context(format!("{name} stayed at its previous commit")));
    }
    Ok(Update::Updated { from, to })
}

/// Deletes an installed plugin.
pub fn remove(config: &Path, name: &str) -> Result<PathBuf> {
    validate_id(name)?;
    let root = directory(config)?.join(name);
    ensure!(
        root.join(PLUGIN_FILE).is_file(),
        "no installed plugin is named {name}. A plugin that plugins.paths lists stays where it is"
    );
    fs::remove_dir_all(&root).with_context(|| format!("remove {}", root.display()))?;
    Ok(root)
}

/// The installed plugin `name` as the configuration loads it.
fn loaded_plugin(config: &Path, name: &str) -> Result<Plugin> {
    LoadedConfig::load(config.to_owned())?
        .plugins
        .into_iter()
        .find(|plugin| plugin.installed && plugin.name == name)
        .context("the plugin did not load")
}

fn clone(url: &str, reference: Option<&str>, target: &Path) -> Result<()> {
    let mut command = Command::new("git");
    command.args(["clone", "--quiet", "--depth", "1"]);
    if let Some(reference) = reference {
        command.args(["--branch", reference]);
    }
    command.arg("--").arg(url).arg(target);
    run(command).context("clone the plugin")?;
    Ok(())
}

fn git(directory: &Path, arguments: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(directory).args(arguments);
    run(command)
}

fn run(mut command: Command) -> Result<String> {
    let output = command
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()
        .context("run git")?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        bail!("git failed: {}", detail.trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

#[derive(Default)]
struct Budget {
    entries: usize,
    bytes: u64,
}

/// Copies a plugin directory without its Git data. Links are refused, so the copy holds only
/// what the directory itself contains.
fn copy_tree(source: &Path, target: &Path, budget: &mut Budget) -> Result<()> {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source).with_context(|| format!("read {}", source.display()))? {
        let entry = entry?;
        if entry.file_name() == ".git" {
            continue;
        }
        budget.entries += 1;
        ensure!(
            budget.entries <= MAX_COPIED_ENTRIES,
            "a plugin directory holds at most {MAX_COPIED_ENTRIES} files and folders"
        );
        let kind = entry.file_type()?;
        let to = target.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &to, budget)?;
        } else if kind.is_file() {
            budget.bytes += entry.metadata()?.len();
            ensure!(
                budget.bytes <= MAX_COPIED_BYTES,
                "a plugin directory holds at most {} MiB",
                MAX_COPIED_BYTES / 1024 / 1024
            );
            fs::copy(entry.path(), &to)?;
        } else {
            bail!(
                "{} is a link or special file, which a plugin cannot hold",
                entry.path().display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources_are_directories_or_git_urls_with_a_name_to_take() {
        let directory = tempfile::tempdir().unwrap();
        let kit = directory.path().join("review-kit");
        fs::create_dir(&kit).unwrap();
        let text = kit.to_string_lossy().into_owned();
        let source = Source::parse(&text, None).unwrap();
        assert_eq!(source.name().as_deref(), Some("review-kit"));
        assert!(Source::parse(&text, Some("main")).is_err());

        for (url, name) in [
            (
                "https://example.com/team/review-kit.git",
                Some("review-kit"),
            ),
            ("git@example.com:team/docs_kit", Some("docs_kit")),
            ("ssh://example.com/team/kit.v2.git", None),
        ] {
            let source = Source::parse(url, Some("v1.0")).unwrap();
            assert_eq!(source.name().as_deref(), name, "{url}");
        }
        assert!(Source::parse("-upload-pack=x", None).is_err());
        assert!(Source::parse("https://example.com/kit", Some("--upload-pack=x")).is_err());
        assert!(Source::parse("missing-directory", None).is_err());
    }

    #[test]
    fn a_copied_plugin_leaves_out_git_data_and_refuses_links() {
        let source = tempfile::tempdir().unwrap();
        fs::write(source.path().join(PLUGIN_FILE), "return {}").unwrap();
        fs::create_dir_all(source.path().join(".git/objects")).unwrap();
        fs::create_dir_all(source.path().join("skills/lint")).unwrap();
        fs::write(source.path().join("skills/lint/SKILL.md"), "---\n---\n").unwrap();
        let target = tempfile::tempdir().unwrap();
        let copy = target.path().join("kit");
        copy_tree(source.path(), &copy, &mut Budget::default()).unwrap();
        assert!(copy.join("skills/lint/SKILL.md").is_file());
        assert!(!copy.join(".git").exists());

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hosts", source.path().join("hosts")).unwrap();
            let error = copy_tree(
                source.path(),
                &target.path().join("linked"),
                &mut Budget::default(),
            )
            .unwrap_err();
            assert!(
                error.to_string().contains("link or special file"),
                "{error}"
            );
        }
    }
}
