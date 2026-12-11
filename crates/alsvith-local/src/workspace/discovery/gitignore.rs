use std::{ffi::OsString, fs::File, path::Path};

use alsvith_core::Rule;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::workspace::{Workspace, read_at};

#[derive(Default)]
pub(super) struct IgnoreRules(Vec<Gitignore>);

impl IgnoreRules {
    pub(super) fn enter(&mut self, workspace: &Workspace, directory: &File, path: &Path) {
        // The walk visits one directory at a time. Drop the rules of any previous sibling.
        while self
            .0
            .last()
            .is_some_and(|rules| !path.starts_with(rules.path()))
        {
            self.0.pop();
        }
        let ignore_file = path.join(".gitignore");
        if workspace.excluded(&ignore_file) || workspace.path_read(&ignore_file) != Rule::Allow {
            return;
        }
        // Read through the workspace handle and pass only text to the pattern matcher.
        let Ok(Some(file)) = read_at(directory, &OsString::from(".gitignore")) else {
            return;
        };
        let Ok(text) = std::str::from_utf8(&file.bytes) else {
            return;
        };
        let mut builder = GitignoreBuilder::new(path);
        for line in text.trim_start_matches('\u{feff}').lines() {
            let _ = builder.add_line(None, line);
        }
        if let Ok(rules) = builder.build()
            && !rules.is_empty()
        {
            self.0.push(rules);
        }
    }

    pub(super) fn is_ignored(&self, path: &Path, directory: bool) -> bool {
        self.0
            .iter()
            .rev()
            .map(|rules| rules.matched(path, directory))
            .find(|result| !result.is_none())
            .is_some_and(|result| result.is_ignore())
    }
}
