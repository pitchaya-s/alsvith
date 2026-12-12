//! Folders outside the workspace that the file tools read by name, such as a neighbouring
//! repository or a library's sources.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

use super::Workspace;
use crate::config::{MAX_FOLDERS, expand_home};

const MAX_NAME_CHARS: usize = 40;

/// A folder outside the workspace. The file tools read it with the same exclusions as the
/// workspace and never change it.
#[derive(Clone)]
pub(crate) struct Folder {
    pub(crate) name: String,
    pub(crate) workspace: Workspace,
}

/// Folder names whose contents are secrets or Alsvith's own records.
const PRIVATE_NAMES: [&str; 8] = [
    ".alsvith", ".aws", ".config", ".docker", ".git", ".gnupg", ".kube", ".ssh",
];

/// Opens the folders from the settings and the command line, in that order. A relative path
/// from the settings starts at the workspace folder, and one from the command line is already
/// absolute. A folder named twice is opened once, and one inside the workspace is skipped
/// because the workspace already holds it. `data` is Alsvith's data folder, which no added
/// folder may reach.
pub(crate) fn open(
    workspace: &Workspace,
    configured: &[PathBuf],
    added: &[PathBuf],
    excludes: &[String],
    respect_gitignore: bool,
    data: &Path,
) -> Result<Vec<Folder>> {
    let data = data.canonicalize().unwrap_or_else(|_| data.to_owned());
    let mut folders: Vec<Folder> = Vec::new();
    for path in configured.iter().chain(added) {
        let expanded = expand_home(path).context("home directory is unavailable")?;
        let path = workspace.root().join(expanded);
        let root = path
            .canonicalize()
            .with_context(|| format!("open the added folder {}", path.display()))?;
        ensure!(
            root.is_dir(),
            "the added folder {} is not a folder",
            root.display()
        );
        if root.starts_with(workspace.root()) {
            continue;
        }
        // A folder that holds the workspace would read it past its own path rules.
        ensure!(
            !workspace.root().starts_with(&root),
            "the added folder {} holds the workspace. Add a folder beside it, or open a folder that holds both as the workspace",
            root.display()
        );
        ensure!(
            !root.starts_with(&data) && !data.starts_with(&root),
            "the added folder {} overlaps the Alsvith data folder",
            root.display()
        );
        if let Some(name) = root.components().find_map(|component| {
            let name = component.as_os_str().to_string_lossy().to_ascii_lowercase();
            (PRIVATE_NAMES.contains(&name.as_str()) || name.starts_with(".alsvith-"))
                .then_some(name)
        }) {
            bail!(
                "the added folder {} is inside {name}, which the file tools never read",
                root.display()
            );
        }
        if folders.iter().any(|folder| folder.workspace.root() == root) {
            continue;
        }
        ensure!(
            folders.len() < MAX_FOLDERS,
            "a session reads at most {MAX_FOLDERS} added folders"
        );
        let name = unique_name(&root, &folders);
        let opened = Workspace::open(&root, excludes)?.with_gitignore(respect_gitignore);
        folders.push(Folder {
            name,
            workspace: opened,
        });
    }
    Ok(folders)
}

/// The folder's own name, made fit for a tool argument and distinct from the names before it.
fn unique_name(root: &Path, taken: &[Folder]) -> String {
    let name: String = root
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .take(MAX_NAME_CHARS)
        .collect();
    let base = match name.trim_matches(['-', '.']) {
        "" => "folder",
        trimmed => trimmed,
    };
    let mut name = base.to_owned();
    let mut number = 2;
    while taken.iter().any(|folder| folder.name == name) {
        name = format!("{base}-{number}");
        number += 1;
    }
    name
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn folders_beside_the_workspace_open_once_under_distinct_names() {
        let root = tempfile::tempdir().unwrap();
        for folder in [
            "project/src",
            "api",
            "other/api",
            "my docs",
            "data",
            "home/.ssh/keys",
        ] {
            fs::create_dir_all(root.path().join(folder)).unwrap();
        }
        let workspace = Workspace::open(&root.path().join("project"), &[]).unwrap();
        let data = root.path().join("data");
        let open = |configured: &[&str], added: &[PathBuf]| {
            let configured: Vec<PathBuf> = configured.iter().map(PathBuf::from).collect();
            open(&workspace, &configured, added, &[], true, &data)
        };
        let folders = open(
            &["../api", "../other/api", ".", "src"],
            &[root.path().join("my docs"), root.path().join("api")],
        )
        .unwrap();
        let names: Vec<_> = folders.iter().map(|folder| folder.name.as_str()).collect();
        assert_eq!(names, ["api", "api-2", "my-docs"]);

        for (refused, reason) in [
            ("..", "holds the workspace"),
            ("../data", "Alsvith data folder"),
            ("../home/.ssh/keys", "inside .ssh"),
        ] {
            let error = open(&[refused], &[]).err().unwrap();
            assert!(error.to_string().contains(reason), "{error}");
        }
        assert!(open(&["../missing"], &[]).is_err());
    }
}
