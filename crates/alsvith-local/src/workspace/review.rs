use std::{ffi::OsString, fmt::Write, path::Path, time::Duration};

use anyhow::{Context, Result, ensure};
use similar::TextDiff;

use crate::session::GitReviewTarget;

use super::{
    Workspace,
    git::{GitOutput, checkout_git, git},
};

const MAX_FILE_BYTES: usize = 64 * 1024;
const MAX_PATHS: usize = 96;
const RAW_DIFF: &[&str] = &[
    "--raw",
    "--no-abbrev",
    "-z",
    "--relative",
    "--no-renames",
    "--no-ext-diff",
    "--no-textconv",
    "--ignore-submodules=none",
];

/// Collect only permitted paths, using Git object IDs for historical bytes and anchored
/// file reads for current bytes. Each patch has exactly one path, including across renames.
pub(crate) async fn collect(
    workspace: &Workspace,
    target: &GitReviewTarget,
    limit: usize,
) -> Result<String> {
    let root = workspace.root();
    let inside = review_git(root, &["rev-parse", "--is-inside-work-tree"])
        .await?
        .success()
        .context("Git review requires a workspace in a Git checkout")?;
    ensure!(
        inside == b"true\n",
        "Git review requires a workspace in a Git checkout"
    );
    let (selection, sections) = match target {
        GitReviewTarget::WorkingTree => ("Uncommitted changes".into(), working_tree(root).await?),
        GitReviewTarget::Base(revision) => {
            let (tip, base) = tokio::try_join!(commit(root, "HEAD"), commit(root, revision))?;
            let start = object_id(
                &review_git(root, &["merge-base", &base, &tip])
                    .await?
                    .success()
                    .context("find a common ancestor for the review")?,
            )?;
            let section = committed(root, Some(&start), &tip).await?;
            (
                format!("Branch changes from merge base {start} to {tip}"),
                vec![section],
            )
        }
        GitReviewTarget::Commit(revision) => {
            let tip = commit(root, revision).await?;
            let parent = first_parent(root, &tip).await?;
            (
                format!("Commit {tip}"),
                vec![committed(root, parent.as_deref(), &tip).await?],
            )
        }
    };

    let mut content = String::new();
    let mut withheld = 0;
    let mut omitted = 0;
    let mut eligible = 0;
    let mut summaries = 0;
    for section in sections {
        let mut heading = Some(section.kind.title());
        for change in section.changes()? {
            let Ok(name) = std::str::from_utf8(change.path) else {
                withheld += 1;
                continue;
            };
            let path = Path::new(name);
            if workspace.excluded(path) || workspace.require_automatic_read(path).is_err() {
                withheld += 1;
                continue;
            }
            eligible += 1;
            if eligible > MAX_PATHS || content.len() >= limit {
                omitted += 1;
                continue;
            }
            let Some((mut patch, mut summary)) = section.patch(workspace, name, change).await?
            else {
                continue;
            };
            let separator = heading.map_or_else(String::new, |name| format!("\n{name}\n"));
            if content.len() + separator.len() + patch.len() > limit {
                patch = format!("\n{name:?}\nPatch exceeds the remaining review context.\n");
                summary = true;
            }
            if content.len() + separator.len() + patch.len() > limit {
                omitted += 1;
                continue;
            }
            summaries += usize::from(summary);
            content.push_str(&separator);
            content.push_str(&patch);
            heading = None;
        }
    }
    workspace.validate_scope()?;
    if content.is_empty() {
        ensure!(
            omitted == 0,
            "the selected Git changes exceed the review context limit"
        );
        ensure!(
            withheld == 0,
            "the selected Git changes are withheld by workspace policy or use unsupported paths"
        );
        anyhow::bail!("there are no Git changes in the selected scope");
    }
    let mut review = format!("{selection}\n{content}");
    if withheld > 0 || omitted > 0 || summaries > 0 {
        write!(
            review,
            "\nReview coverage is partial. {withheld} entries withheld by path policy or encoding. {omitted} beyond review limits. {summaries} shown as summaries only.\n"
        )?;
    }
    Ok(review)
}

async fn review_git(root: &Path, args: &[&str]) -> Result<GitOutput> {
    let mut command = vec![OsString::from("--no-replace-objects")];
    command.extend(args.iter().map(OsString::from));
    git(root, command).await
}

async fn commit(root: &Path, revision: &str) -> Result<String> {
    let output = review_git(
        root,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ],
    )
    .await?
    .success()
    .with_context(|| format!("resolve Git review revision {revision:?}"))?;
    object_id(&output)
}

async fn first_parent(root: &Path, commit: &str) -> Result<Option<String>> {
    // A shallow commit still names its parent. Its change set requires that parent's tree.
    let object = review_git(root, &["cat-file", "commit", commit])
        .await?
        .success()?;
    object
        .split(|&byte| byte == b'\n')
        .take_while(|line| !line.is_empty())
        .find_map(|line| line.strip_prefix(b"parent "))
        .map(object_id)
        .transpose()
}

fn object_id(output: &[u8]) -> Result<String> {
    let id = std::str::from_utf8(output)?.trim();
    ensure!(valid_object(id), "Git returned an invalid object ID");
    Ok(id.into())
}

fn valid_object(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

async fn working_tree(root: &Path) -> Result<Vec<Section>> {
    let mut staged = vec!["diff", "--cached"];
    staged.extend(RAW_DIFF);
    staged.push("--");
    let unstaged: Vec<_> = ["--no-replace-objects", "diff-files"]
        .into_iter()
        .chain(RAW_DIFF.iter().copied())
        .chain(["--"])
        .map(OsString::from)
        .collect();
    let (staged, unstaged, untracked) = tokio::try_join!(
        review_git(root, &staged),
        checkout_git(root, unstaged),
        review_git(
            root,
            &["ls-files", "--others", "--exclude-standard", "-z", "--"]
        ),
    )?;
    Ok(vec![
        Section::new(Kind::Staged, staged.success()?),
        Section::new(Kind::Unstaged, unstaged.success()?),
        Section::new(Kind::Untracked, untracked.success()?),
    ])
}

async fn committed(root: &Path, before: Option<&str>, after: &str) -> Result<Section> {
    let mut args = vec!["diff-tree", "--no-commit-id", "-r", "--root"];
    args.extend(RAW_DIFF);
    args.extend(before);
    args.extend([after, "--"]);
    let changes = review_git(root, &args)
        .await?
        .success()
        .context("compare Git trees for the selected review")?;
    Ok(Section::new(Kind::Committed, changes))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Staged,
    Unstaged,
    Untracked,
    Committed,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::Staged => "Staged changes",
            Self::Unstaged => "Unstaged changes",
            Self::Untracked => "Untracked files",
            Self::Committed => "Committed changes",
        }
    }
}

struct Section {
    kind: Kind,
    records: Vec<u8>,
}

impl Section {
    fn new(kind: Kind, records: Vec<u8>) -> Self {
        Self { kind, records }
    }

    fn changes(&self) -> Result<Vec<Change<'_>>> {
        if self.records.is_empty() {
            return Ok(Vec::new());
        }
        let records = self
            .records
            .strip_suffix(&[0])
            .context("incomplete Git change list")?;
        let mut fields = records.split(|&byte| byte == 0);
        let mut changes = Vec::new();
        while let Some(record) = fields.next() {
            if self.kind == Kind::Untracked {
                changes.push(Change {
                    path: record,
                    before: Entry {
                        mode: "000000",
                        object: "",
                    },
                    after: Entry {
                        mode: "100644",
                        object: "",
                    },
                    status: "A",
                });
            } else {
                let path = fields.next().context("Git change is missing its path")?;
                let header = std::str::from_utf8(record)?
                    .strip_prefix(':')
                    .context("invalid Git change header")?;
                let parts: Vec<_> = header.split_ascii_whitespace().collect();
                let [old_mode, new_mode, old_object, new_object, status] = parts.as_slice() else {
                    anyhow::bail!("invalid Git change header");
                };
                ensure!(
                    valid_object(old_object) && valid_object(new_object),
                    "Git change has an invalid object ID"
                );
                changes.push(Change {
                    path,
                    before: Entry {
                        mode: old_mode,
                        object: old_object,
                    },
                    after: Entry {
                        mode: new_mode,
                        object: new_object,
                    },
                    status,
                });
            }
        }
        Ok(changes)
    }

    async fn patch(
        &self,
        workspace: &Workspace,
        name: &str,
        change: Change<'_>,
    ) -> Result<Option<(String, bool)>> {
        let path = Path::new(name);
        let live = matches!(self.kind, Kind::Unstaged | Kind::Untracked);
        let header = format!("\nPath {name:?}\n");
        if change.status == "U" {
            return Ok(Some((header + "Unmerged changes in the index.\n", true)));
        }
        let (before, after) = tokio::try_join!(
            change.before.text(workspace, path, false),
            change.after.text(workspace, path, live)
        )?;
        let (Some(before), Some(after)) = (before, after) else {
            return Ok(Some((
                header + "Content is unavailable as bounded regular UTF-8 text.\n",
                true,
            )));
        };
        let mut patch = header;
        if self.kind == Kind::Untracked && after.is_empty() {
            patch.push_str("Empty untracked file.\n");
        } else if self.kind != Kind::Untracked && change.before.mode != change.after.mode {
            writeln!(
                patch,
                "Git modes {} to {}.",
                change.before.mode, change.after.mode
            )?;
        } else if before == after {
            return Ok(None);
        }
        if before != after {
            let before_name = change.before.diff_name("a", name);
            let after_name = change.after.diff_name("b", name);
            let diff = tokio::task::spawn_blocking(move || {
                TextDiff::configure()
                    .timeout(Duration::from_millis(100))
                    .diff_lines(&before, &after)
                    .unified_diff()
                    .context_radius(3)
                    .header(&before_name, &after_name)
                    .to_string()
            })
            .await?;
            patch.push_str(&diff);
        }
        Ok(Some((patch, false)))
    }
}

struct Change<'a> {
    path: &'a [u8],
    before: Entry<'a>,
    after: Entry<'a>,
    status: &'a str,
}

#[derive(Clone, Copy)]
struct Entry<'a> {
    mode: &'a str,
    object: &'a str,
}

impl Entry<'_> {
    fn diff_name(self, prefix: &str, name: &str) -> String {
        if self.mode == "000000" {
            return "/dev/null".into();
        }
        let label = format!("{prefix}/{name}");
        if name.chars().any(char::is_control) {
            format!("{label:?}")
        } else {
            label
        }
    }

    async fn text(self, workspace: &Workspace, path: &Path, live: bool) -> Result<Option<String>> {
        if self.mode == "000000" {
            return Ok(Some(String::new()));
        }
        if !matches!(self.mode, "100644" | "100755") {
            return Ok(None);
        }
        let bytes = if live {
            let workspace = workspace.clone();
            let path = path.to_owned();
            let file = tokio::task::spawn_blocking(move || {
                workspace.read_if_present_with_limit(&path, MAX_FILE_BYTES)
            })
            .await?;
            let Ok(Some(file)) = file else {
                return Ok(None);
            };
            file.bytes
        } else {
            let root = workspace.root();
            let size = review_git(root, &["cat-file", "-s", self.object])
                .await?
                .success()?;
            let size: usize = std::str::from_utf8(&size)?.trim().parse()?;
            if size > MAX_FILE_BYTES {
                return Ok(None);
            }
            review_git(root, &["cat-file", "blob", self.object])
                .await?
                .success()?
        };
        Ok(String::from_utf8(bytes)
            .ok()
            .filter(|text| !text.contains('\0')))
    }
}
