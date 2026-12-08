use std::path::Path;

use alsvith_core::ApprovalSubject;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::workspace::{EditBatch, Version, normal_path};

use super::{FileAction, FileOperation};

impl FileAction {
    pub(super) fn subject(&self) -> Option<ApprovalSubject> {
        match &self.operation {
            FileOperation::Read(read) => {
                let path = self.subject_path(&read.path, false)?;
                subject(("file read", &path), format!("Read any excerpt of {path}"))
            }
            FileOperation::List(list, _) => {
                // A glob only narrows the listing, so it shares the directory's approval.
                let path = self.subject_path(&list.directory, true)?;
                subject(
                    ("file list", &path),
                    format!("List permitted files under {path}"),
                )
            }
            FileOperation::Search(scan) => {
                let path = self.subject_path(&scan.directory, true)?;
                // A glob only narrows the scan. Matching options change what is disclosed.
                if !(scan.regex || scan.ignore_case || scan.context > 0) {
                    return subject(
                        ("file search", &path, &scan.query),
                        format!("Search {path} for {:?}", scan.query),
                    );
                }
                let mut summary = format!(
                    "Search {path} for {} {:?}",
                    if scan.regex {
                        "pattern"
                    } else {
                        "literal text"
                    },
                    scan.query
                );
                if scan.ignore_case {
                    summary.push_str(", ignoring case");
                }
                if scan.context > 0 {
                    summary.push_str(&format!(", with {} context lines", scan.context));
                }
                subject(
                    (
                        "file search",
                        &path,
                        &scan.query,
                        scan.regex,
                        scan.ignore_case,
                        scan.context,
                    ),
                    summary,
                )
            }
            FileOperation::Edit(batch) => self.edit_subject(batch),
            FileOperation::Git => subject(
                "git inspect",
                "Inspect Git HEAD and its permitted reference".into(),
            ),
        }
    }

    fn edit_subject(&self, batch: &EditBatch) -> Option<ApprovalSubject> {
        if let [change] = batch.changes.as_slice()
            && let Some(replacement) = &change.replacement
            && replacement.mode
                == change
                    .baseline
                    .as_ref()
                    .map_or(0o600, |file| file.permissions() & 0o777)
        {
            let path = self.subject_path(&change.path, false)?;
            let original = change.baseline.as_ref().map(version_identity);
            let replacement = content_hash(&replacement.bytes);
            return subject(
                ("file edit", &path, original, replacement),
                format!("Apply this exact content change to {path}"),
            );
        }
        let files = batch
            .changes
            .iter()
            .map(|change| {
                let path = self.subject_path(&change.path, false)?;
                let original = change.baseline.as_ref().map(version_identity);
                let replacement = change
                    .replacement
                    .as_ref()
                    .map(|file| (content_hash(&file.bytes), file.mode));
                Some((path, original, replacement))
            })
            .collect::<Option<Vec<_>>>()?;
        subject(
            ("file group", &files),
            format!("Apply these exact changes to {}", self.plan.target),
        )
    }

    fn subject_path(&self, path: &Path, allow_root: bool) -> Option<String> {
        let path = normal_path(path)?;
        if allow_root && path.as_os_str().is_empty() {
            return Some(".".into());
        }
        self.workspace.validate_path(&path).ok()?;
        path.into_os_string().into_string().ok()
    }
}

fn version_identity(version: &Version) -> (&str, u32) {
    #[cfg(target_os = "linux")]
    {
        (version.sha256.as_str(), version.mode)
    }
    #[cfg(not(target_os = "linux"))]
    {
        (version.sha256.as_str(), 0)
    }
}

fn content_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn subject(identity: impl Serialize, summary: String) -> Option<ApprovalSubject> {
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &identity).ok()?;
    Some(ApprovalSubject {
        fingerprint: format!("{:x}", digest.finalize()),
        summary,
    })
}
