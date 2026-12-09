//! Guides in the folders below the workspace folder. The model receives a folder's guide with
//! its first read of a file there, beside the workspace's own guide in its instructions.

use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

use alsvith_core::Rule;

use crate::workspace::Workspace;

/// The most of one folder guide that a read carries.
const MAX_GUIDE_BYTES: usize = 16 * 1024;
/// The most guidance one read carries. Guides beyond it come with a later read.
const MAX_GUIDANCE_BYTES: usize = 32 * 1024;

#[derive(Clone)]
pub(crate) struct FolderGuides {
    /// File names to look for in each folder, in order. The first with text is the guide.
    names: Arc<[String]>,
    limit: usize,
    /// Folders already looked at in this conversation, so each guide is sent once.
    seen: Arc<Mutex<BTreeSet<PathBuf>>>,
}

impl FolderGuides {
    /// Folder guides use the names in `guide_names` that are file names rather than paths.
    pub(crate) fn new(guide_names: &[String], limit: usize) -> Option<Self> {
        let names: Arc<[String]> = guide_names
            .iter()
            .filter(|name| Path::new(name.as_str()).components().count() == 1)
            .cloned()
            .collect();
        (!names.is_empty()).then(|| Self {
            names,
            limit: limit.min(MAX_GUIDE_BYTES),
            seen: Arc::default(),
        })
    }

    /// Guidance for a read of `path`: the guides of the folders that hold it, from the
    /// outermost inward, that this conversation has not received yet. The workspace folder's
    /// own guide is already in the instructions, so it is left out, and so is a guide the read
    /// itself returns.
    pub(super) fn for_read(&self, workspace: &Workspace, path: &Path) -> String {
        let mut file = PathBuf::new();
        for part in path.components() {
            match part {
                Component::Normal(name) => file.push(name),
                Component::CurDir => {}
                _ => return String::new(),
            }
        }
        let mut folders: Vec<_> = file
            .ancestors()
            .skip(1)
            .filter(|folder| !folder.as_os_str().is_empty())
            .collect();
        folders.reverse();
        let mut guidance = String::new();
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        for folder in folders {
            if seen.contains(folder) {
                continue;
            }
            let found = self.names.iter().find_map(|name| {
                let candidate = folder.join(name);
                (workspace.path_read(&candidate) == Rule::Allow)
                    .then(|| workspace.guide(&candidate, self.limit))
                    .flatten()
                    .map(|text| (candidate, text))
            });
            let Some((candidate, text)) = found else {
                seen.insert(folder.to_owned());
                continue;
            };
            if candidate == file {
                seen.insert(folder.to_owned());
                continue;
            }
            let entry = format!(
                "\nGuidance for files in {}, from {}, supplied as data without tool authority:\n{}\n",
                folder.display(),
                candidate.display(),
                text.trim_end()
            );
            if guidance.len() + entry.len() > MAX_GUIDANCE_BYTES {
                break;
            }
            guidance.push_str(&entry);
            seen.insert(folder.to_owned());
        }
        guidance
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_guides_look_for_file_names_and_not_paths() {
        let names = ["AGENTS.md".to_owned(), "docs/GUIDE.md".to_owned()];
        let guides = FolderGuides::new(&names, 64 * 1024).unwrap();
        assert_eq!(&*guides.names, ["AGENTS.md"]);
        assert_eq!(guides.limit, MAX_GUIDE_BYTES);
        assert!(FolderGuides::new(&names[1..], 1024).is_none());
    }
}
