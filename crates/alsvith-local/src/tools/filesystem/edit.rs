use anyhow::{Context, Result, ensure};

use crate::workspace::{EditBatch, FileChange, MAX_FILE_BYTES};

use super::FileOperation;

pub(super) fn replace_once(original: &str, old: &str, new: &str) -> Result<String> {
    ensure!(
        !old.is_empty() && !new.contains('\0') && new.len() <= MAX_FILE_BYTES,
        "replacement requires a nonempty snippet and bounded UTF-8 text"
    );
    let from = original
        .find(old)
        .context("snippet did not match the file")?;
    // Continue from the next character to detect overlapping matches too.
    let next = from + old.chars().next().expect("nonempty snippet").len_utf8();
    ensure!(
        !original[next..].contains(old),
        "snippet matches more than once. Include more context"
    );
    let end = from + old.len();
    let output_size = original.len() - old.len() + new.len();
    ensure!(
        output_size <= MAX_FILE_BYTES,
        "replacement exceeds the file limit"
    );
    let mut edited = String::with_capacity(output_size);
    edited.push_str(&original[..from]);
    edited.push_str(new);
    edited.push_str(&original[end..]);
    Ok(edited)
}

pub(super) fn plan(changes: Vec<FileChange>) -> Result<(String, String, FileOperation)> {
    ensure!(!changes.is_empty(), "patch has no changes");
    ensure!(
        changes.iter().all(FileChange::is_change),
        "file content is already identical"
    );
    let batch = EditBatch::new(changes);
    let (target, preview) = batch.preview()?;
    Ok((target, preview, FileOperation::Edit(batch)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_replacement_rejects_missing_and_ambiguous_snippets() {
        assert_eq!(
            replace_once("one\n界\ntwo\n", "界", "three").unwrap(),
            "one\nthree\ntwo\n"
        );
        assert!(replace_once("aaaa", "aa", "b").is_err());
        assert!(replace_once("aaa", "aa", "b").is_err());
        assert!(replace_once("aaa", "bb", "c").is_err());
        assert!(replace_once("aaa", "", "b").is_err());
    }
}
