use std::{
    iter::Peekable,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};

use crate::workspace::normal_path;

use super::{MAX_PATHS, hunks::Hunk, syntax};

pub(super) struct FilePatch<'a> {
    pub from: Option<PathBuf>,
    pub to: Option<PathBuf>,
    pub old_exec: Option<bool>,
    pub new_exec: Option<bool>,
    pub hunks: Vec<Hunk<'a>>,
}

#[derive(Default)]
struct GitHeader<'a> {
    old_exec: Option<bool>,
    new_exec: Option<bool>,
    creation: bool,
    deletion: bool,
    rename_from: Option<&'a str>,
    rename_to: Option<&'a str>,
}

pub(super) fn parse(input: &str, strip: Option<usize>) -> Result<Vec<FilePatch<'_>>> {
    let mut lines = input.split_terminator('\n').peekable();
    let mut files = Vec::new();
    while let Some(line) = lines.next() {
        let line = syntax(line);
        if line.is_empty() {
            continue;
        }
        ensure!(
            files.len() < MAX_PATHS,
            "a patch may touch at most {MAX_PATHS} paths"
        );
        files.push(
            parse_file(line, &mut lines, strip)
                .with_context(|| format!("patch file {}", files.len() + 1))?,
        );
    }
    ensure!(!files.is_empty(), "patch contains no file changes");
    Ok(files)
}

fn parse_file<'a>(
    first: &'a str,
    input: &mut Peekable<impl Iterator<Item = &'a str>>,
    strip: Option<usize>,
) -> Result<FilePatch<'a>> {
    let mut header = GitHeader::default();
    let git = first.strip_prefix("diff --git ");
    let mut heading = Some(first);
    if git.is_some() {
        while let Some(line) = input.peek() {
            if !header.consume(syntax(line))? {
                break;
            }
            input.next();
        }
        heading = input.next_if(|line| line.starts_with("--- ")).map(syntax);
    }

    let rename = header.rename_paths()?;
    let git_rename = rename
        .as_ref()
        .map(|paths| {
            metadata_paths(
                git.context("rename needs a Git header")?,
                strip,
                Some(paths),
            )
        })
        .transpose()?;
    let (from, to) = if let Some(heading) = heading {
        let old = heading
            .strip_prefix("--- ")
            .context("expected an old file header starting with ---")?;
        let new = input
            .next()
            .map(syntax)
            .and_then(|line| line.strip_prefix("+++ "))
            .context("expected a new file header starting with +++")?;
        let old = header_path(old)?;
        let new = header_path(new)?;
        let strip = strip.unwrap_or_else(|| usize::from(standard_prefixes(&old, &new)));
        (patch_path(&old, strip)?, patch_path(&new, strip)?)
    } else if let Some((from, to)) = &git_rename {
        (Some(from.clone()), Some(to.clone()))
    } else {
        let (path, _) = metadata_paths(git.context("missing file headers")?, strip, None)?;
        (
            (!header.creation).then(|| path.clone()),
            (!header.deletion).then_some(path),
        )
    };

    ensure!(
        from.is_some() || to.is_some(),
        "at least one file path is required"
    );
    ensure!(
        !header.creation || from.is_none(),
        "new file mode requires a creation"
    );
    ensure!(
        !header.deletion || to.is_none(),
        "deleted file mode requires a removal"
    );
    if let Some((old, new)) = git_rename {
        ensure!(
            from.as_ref() == Some(&old) && to.as_ref() == Some(&new) && old != new,
            "rename paths disagree with file headers"
        );
    } else if let (Some(from), Some(to)) = (&from, &to) {
        ensure!(from == to, "different paths require Git rename metadata");
    }

    let mut hunks = Vec::new();
    while let Some(heading) = input.next_if(|line| line.starts_with("@@ ")) {
        hunks.push(Hunk::parse(syntax(heading), input)?);
    }
    ensure!(
        !hunks.is_empty()
            || (git.is_some()
                && (header.creation
                    || header.deletion
                    || header.new_exec.is_some()
                    || header.rename_from.is_some())),
        "patch file is missing its change hunks or Git metadata"
    );
    Ok(FilePatch {
        from,
        to,
        old_exec: header.old_exec,
        new_exec: header.new_exec,
        hunks,
    })
}

impl<'a> GitHeader<'a> {
    fn consume(&mut self, line: &'a str) -> Result<bool> {
        if let Some(mode) = line.strip_prefix("new file mode ") {
            ensure!(
                !self.creation && !self.deletion,
                "conflicting Git file metadata"
            );
            self.creation = true;
            set_mode(&mut self.new_exec, mode)?;
        } else if let Some(mode) = line.strip_prefix("deleted file mode ") {
            ensure!(
                !self.creation && !self.deletion,
                "conflicting Git file metadata"
            );
            self.deletion = true;
            set_mode(&mut self.old_exec, mode)?;
        } else if let Some(mode) = line.strip_prefix("old mode ") {
            set_mode(&mut self.old_exec, mode)?;
        } else if let Some(mode) = line.strip_prefix("new mode ") {
            set_mode(&mut self.new_exec, mode)?;
        } else if let Some(path) = line.strip_prefix("rename from ") {
            ensure!(
                self.rename_from.replace(path).is_none(),
                "duplicate rename source"
            );
        } else if let Some(path) = line.strip_prefix("rename to ") {
            ensure!(
                self.rename_to.replace(path).is_none(),
                "duplicate rename destination"
            );
        } else if let Some(index) = line.strip_prefix("index ") {
            if let Some((_, mode)) = index.split_once(' ') {
                regular_mode(mode)?;
            }
        } else if line.starts_with("similarity index ") || line.starts_with("dissimilarity index ")
        {
            // The current contents and hunks determine the result.
        } else if line.starts_with("GIT binary patch") || line.starts_with("Binary files ") {
            bail!("only unified text patches are supported");
        } else if line.starts_with("copy from ") || line.starts_with("copy to ") {
            bail!("copy metadata requires a separate file creation");
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    fn rename_paths(&self) -> Result<Option<(PathBuf, PathBuf)>> {
        match (self.rename_from, self.rename_to) {
            (None, None) => Ok(None),
            (Some(from), Some(to)) => {
                ensure!(
                    !self.creation && !self.deletion,
                    "rename conflicts with Git file metadata"
                );
                Ok(Some((
                    relative_path(&header_path(from)?, 0)?,
                    relative_path(&header_path(to)?, 0)?,
                )))
            }
            _ => bail!("Git rename requires both source and destination"),
        }
    }
}

fn set_mode(slot: &mut Option<bool>, mode: &str) -> Result<()> {
    ensure!(
        slot.replace(regular_mode(mode)?).is_none(),
        "duplicate Git file mode"
    );
    Ok(())
}

fn regular_mode(mode: &str) -> Result<bool> {
    match mode {
        "100644" => Ok(false),
        "100755" => Ok(true),
        _ => bail!("patch mode must describe a regular file"),
    }
}

fn standard_prefixes(old: &str, new: &str) -> bool {
    (old == "/dev/null" || old.starts_with("a/")) && (new == "/dev/null" || new.starts_with("b/"))
}

fn patch_path(path: &str, strip: usize) -> Result<Option<PathBuf>> {
    if path == "/dev/null" {
        Ok(None)
    } else {
        relative_path(path, strip).map(Some)
    }
}

fn relative_path(path: &str, strip: usize) -> Result<PathBuf> {
    let normal = normal_path(Path::new(path)).context("patch path must be workspace relative")?;
    let path: PathBuf = normal.components().skip(strip).collect();
    ensure!(
        !path.as_os_str().is_empty(),
        "patch strip removes the entire path"
    );
    Ok(path)
}

fn metadata_paths(
    pair: &str,
    strip: Option<usize>,
    rename: Option<&(PathBuf, PathBuf)>,
) -> Result<(PathBuf, PathBuf)> {
    ensure!(pair.len() <= 4 * 1024, "Git file header is too long");
    // Git paths can contain unquoted spaces. Match against the known relationship.
    let matching = |left, right| -> Option<(PathBuf, PathBuf)> {
        let old = header_path(left).ok()?;
        let new = header_path(right).ok()?;
        let strip = strip.unwrap_or_else(|| usize::from(standard_prefixes(&old, &new)));
        let from = relative_path(&old, strip).ok()?;
        let to = relative_path(&new, strip).ok()?;
        let agrees = match rename {
            Some((source, destination)) => {
                Path::new(&old).ends_with(source) && Path::new(&new).ends_with(destination)
            }
            None => from == to,
        };
        agrees.then_some((from, to))
    };
    let mut paths = pair
        .match_indices(' ')
        .filter_map(|(index, _)| matching(&pair[..index], &pair[index + 1..]));
    let path = paths
        .next()
        .context("Git metadata needs matching file paths")?;
    ensure!(paths.next().is_none(), "ambiguous Git file header");
    Ok(path)
}

fn header_path(field: &str) -> Result<String> {
    if let Some(field) = field.strip_prefix('"') {
        return quoted_path(field);
    }
    Ok(field
        .split_once('\t')
        .map_or(field, |(path, _)| path)
        .to_owned())
}

fn quoted_path(field: &str) -> Result<String> {
    let mut bytes = field.as_bytes().iter().copied().peekable();
    let mut path = Vec::new();
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => {
                ensure!(
                    bytes.peek().is_none_or(|byte| *byte == b'\t'),
                    "unexpected text after quoted patch path"
                );
                return String::from_utf8(path).context("patch path is not UTF-8");
            }
            b'\\' => match bytes.next().context("incomplete Git path escape")? {
                byte @ (b'\\' | b'"') => path.push(byte),
                digit @ b'0'..=b'3' => {
                    let second = bytes
                        .next()
                        .filter(|d| matches!(d, b'0'..=b'7'))
                        .context("invalid Git path escape")?;
                    let third = bytes
                        .next()
                        .filter(|d| matches!(d, b'0'..=b'7'))
                        .context("invalid Git path escape")?;
                    path.push(((digit - b'0') << 6) | ((second - b'0') << 3) | (third - b'0'));
                }
                _ => bail!("unsupported Git path escape"),
            },
            byte => path.push(byte),
        }
    }
    bail!("unterminated quoted patch path")
}
