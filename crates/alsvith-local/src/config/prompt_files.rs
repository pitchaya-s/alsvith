//! Markdown prompt files that become slash commands, in the folders where coding agents
//! commonly keep them.

use std::{
    collections::BTreeSet,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{enabled_by_default, list, validate_id};
use crate::workspace::Workspace;

const MAX_FILE_BYTES: usize = 64 * 1024;
const MAX_ENTRIES: usize = 256;
const MAX_ROOTS: usize = 16;
const MAX_NAME_BYTES: usize = 60;
const MAX_DESCRIPTION_CHARS: usize = 120;

/// The `prompt_files` settings table.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PromptFileSettings {
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    pub paths: PromptFilePaths,
}

impl Default for PromptFileSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            paths: PromptFilePaths::default(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PromptFilePaths {
    /// Folders of your own prompt files. They may start with `~`.
    #[serde(deserialize_with = "list")]
    pub user: Vec<PathBuf>,
    /// Folders inside the workspace.
    #[serde(deserialize_with = "list")]
    pub workspace: Vec<PathBuf>,
}

impl PromptFileSettings {
    pub(super) fn validate(&self) -> Result<()> {
        for (field, paths) in [
            ("prompt_files.paths.user", &self.paths.user),
            ("prompt_files.paths.workspace", &self.paths.workspace),
        ] {
            ensure!(
                paths.len() <= MAX_ROOTS,
                "{field} accepts at most {MAX_ROOTS} folders"
            );
            ensure!(
                paths.iter().all(|path| !path.as_os_str().is_empty()),
                "{field} cannot hold an empty path"
            );
        }
        ensure!(
            self.paths.workspace.iter().all(|path| {
                path.components()
                    .all(|part| matches!(part, Component::Normal(_) | Component::CurDir))
            }),
            "prompt_files.paths.workspace holds paths inside the workspace without '..'"
        );
        Ok(())
    }
}

/// Where a prompt file was found.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptOrigin {
    Workspace,
    User,
    Plugin,
}

/// A Markdown prompt file that runs as `/NAME`.
#[derive(Clone, Debug, Serialize)]
pub struct PromptFile {
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argument_hint: Option<String>,
    pub source: PathBuf,
    pub origin: PromptOrigin,
    #[serde(skip)]
    template: String,
}

impl PromptFile {
    /// The prompt with `$ARGUMENTS` and `$1` to `$9` replaced. A template without
    /// placeholders gets the argument after it.
    pub fn render(&self, argument: &str) -> String {
        render(&self.template, argument)
    }
}

/// One folder to search, in the order that decides which file a name refers to.
pub struct PromptRoot<'a> {
    pub path: PathBuf,
    pub origin: PromptOrigin,
    /// The workspace that holds a workspace folder, read with its exclusions and rules.
    pub workspace: Option<&'a Workspace>,
}

/// The roots for these settings: the user's folders, then plugins', then the workspace's.
/// A repository you open therefore cannot replace a command of your own.
pub fn roots<'a>(
    settings: &PromptFileSettings,
    config_root: &Path,
    plugins: Vec<PathBuf>,
    workspace: Option<&'a Workspace>,
) -> Vec<PromptRoot<'a>> {
    if !settings.enabled {
        return Vec::new();
    }
    let mut roots: Vec<_> = settings
        .paths
        .user
        .iter()
        .filter_map(|path| expand_home(path))
        .map(|path| PromptRoot {
            path: config_root.join(path),
            origin: PromptOrigin::User,
            workspace: None,
        })
        .collect();
    roots.extend(plugins.into_iter().map(|path| PromptRoot {
        path,
        origin: PromptOrigin::Plugin,
        workspace: None,
    }));
    if let Some(workspace) = workspace {
        roots.extend(settings.paths.workspace.iter().map(|path| PromptRoot {
            path: path.clone(),
            origin: PromptOrigin::Workspace,
            workspace: Some(workspace),
        }));
    }
    roots
}

/// Reads the prompt files in `roots`. The first file with a name wins, and names in `taken`
/// belong to other commands. A folder that cannot be read is passed over.
pub fn discover(roots: &[PromptRoot<'_>], taken: &BTreeSet<String>) -> Vec<PromptFile> {
    let mut found: Vec<PromptFile> = Vec::new();
    for root in roots {
        let opened;
        let (anchor, folder) = match root.workspace {
            Some(workspace) => (workspace, root.path.as_path()),
            None => {
                if !root.path.is_dir() {
                    continue;
                }
                let Ok(workspace) = Workspace::open(&root.path, &[]) else {
                    continue;
                };
                opened = workspace;
                (&opened, Path::new(""))
            }
        };
        let Ok(mut names) = anchor.child_files(folder, MAX_ENTRIES) else {
            continue;
        };
        names.sort();
        for file_name in names {
            let Some(name) = file_name.strip_suffix(".md") else {
                continue;
            };
            if validate_id(name).is_err()
                || name.len() > MAX_NAME_BYTES
                || taken.contains(name)
                || found.iter().any(|prior| prior.name == name)
            {
                continue;
            }
            let relative = folder.join(&file_name);
            if anchor.excluded(&relative) {
                continue;
            }
            let Ok(Some(version)) = anchor.read_version(&relative) else {
                continue;
            };
            if let Ok(file) = parse(
                name,
                &version.bytes,
                anchor.root().join(&relative),
                root.origin,
            ) {
                found.push(file);
            }
        }
    }
    found.sort_by(|left, right| left.name.cmp(&right.name));
    found
}

fn parse(name: &str, bytes: &[u8], source: PathBuf, origin: PromptOrigin) -> Result<PromptFile> {
    ensure!(bytes.len() <= MAX_FILE_BYTES, "prompt file is too large");
    let text = std::str::from_utf8(bytes).context("prompt file is not UTF-8")?;
    let (front, body) = split_frontmatter(text);
    let template = body.trim().to_owned();
    ensure!(!template.is_empty(), "prompt file is empty");
    let field = |key: &str| {
        front.and_then(|front| {
            front.lines().find_map(|line| {
                let (found, value) = line.split_once(':')?;
                (found.trim() == key).then(|| clean(value.trim().trim_matches(['"', '\''])))
            })
        })
    };
    let description = field("description")
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| clean(template.lines().next().unwrap_or_default()));
    Ok(PromptFile {
        name: name.to_owned(),
        description,
        argument_hint: field("argument-hint").filter(|text| !text.is_empty()),
        source,
        origin,
        template,
    })
}

/// Text fit for one line of a menu.
fn clean(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_DESCRIPTION_CHARS)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// The YAML front matter between `---` lines at the top of the file, and the rest.
fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let Some(rest) = text.strip_prefix("---").and_then(|rest| {
        rest.strip_prefix('\n')
            .or_else(|| rest.strip_prefix("\r\n"))
    }) else {
        return (None, text);
    };
    let mut offset = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return (Some(&rest[..offset]), &rest[offset + line.len()..]);
        }
        offset += line.len();
    }
    (None, text)
}

fn render(template: &str, argument: &str) -> String {
    let argument = argument.trim();
    let highest = positional(template).max().unwrap_or(0);
    if highest == 0 && !template.contains("$ARGUMENTS") {
        return if argument.is_empty() {
            template.to_owned()
        } else {
            format!("{template}\n\n{argument}")
        };
    }
    let words = split_words(argument);
    // The highest placeholder takes its word and every word after it.
    let word = |n: usize| match words.get(n - 1..) {
        Some(rest) if n == highest => rest.join(" "),
        _ => words.get(n - 1).cloned().unwrap_or_default(),
    };
    let mut text = String::with_capacity(template.len() + argument.len());
    let mut rest = template;
    while let Some(at) = rest.find('$') {
        text.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(tail) = after.strip_prefix("ARGUMENTS") {
            text.push_str(argument);
            rest = tail;
        } else if let Some(n) = digit_placeholder(after) {
            text.push_str(&word(n));
            rest = &after[1..];
        } else {
            text.push('$');
            rest = after;
        }
    }
    text.push_str(rest);
    text
}

/// The numbers of the `$1` to `$9` placeholders in a template.
fn positional(template: &str) -> impl Iterator<Item = usize> + '_ {
    template
        .match_indices('$')
        .filter_map(|(at, _)| digit_placeholder(&template[at + 1..]))
}

/// The number of a placeholder whose `$` comes right before `after`: one digit from 1 to 9
/// that no other digit follows.
fn digit_placeholder(after: &str) -> Option<usize> {
    let mut chars = after.chars();
    let digit = chars.next()?.to_digit(10).filter(|digit| *digit > 0)?;
    (!chars.next().is_some_and(|c| c.is_ascii_digit())).then_some(digit as usize)
}

/// Words separated by spaces, where single or double quotes keep words together.
fn split_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut started = false;
    for c in text.chars() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (Some(_), c) => word.push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                started = true;
            }
            (None, c) if c.is_whitespace() => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            (None, c) => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

fn expand_home(path: &Path) -> Option<PathBuf> {
    match path.strip_prefix("~") {
        Ok(rest) => Some(std::env::home_dir()?.join(rest)),
        Err(_) => Some(path.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn placeholders_take_the_whole_argument_or_its_quoted_words() {
        assert_eq!(
            render("Review $ARGUMENTS.", " src/a.rs "),
            "Review src/a.rs."
        );
        assert_eq!(
            render("Check $1 for $2.", r#"src/auth.rs "error handling""#),
            "Check src/auth.rs for error handling."
        );
        // The highest placeholder takes the rest, and a missing word is empty.
        assert_eq!(
            render("Compare $1 with $2.", "api stable branch"),
            "Compare api with stable branch."
        );
        assert_eq!(render("Compare $1 with $2.", "api"), "Compare api with .");
        assert_eq!(
            render("Price is $10 for $1.", "tea"),
            "Price is $10 for tea."
        );
        assert_eq!(
            render("Summarize.", "the meeting"),
            "Summarize.\n\nthe meeting"
        );
        assert_eq!(render("Summarize.", "  "), "Summarize.");
        assert_eq!(split_words(r#"a 'b c' "" d"#), ["a", "b c", "", "d"]);
        // Text an argument brings is not expanded again.
        assert_eq!(render("Say $ARGUMENTS.", "$1 dollars"), "Say $1 dollars.");
        assert_eq!(
            render("Run $1 and $ARGUMENTS.", "$ARGUMENTS"),
            "Run $ARGUMENTS and $ARGUMENTS."
        );
    }

    #[test]
    fn front_matter_gives_the_description_and_argument_hint() {
        let file = parse(
            "review",
            b"---\ndescription: \"Review a file\"\nargument-hint: [path]\nmodel: other\n---\n\nReview $ARGUMENTS.\n",
            PathBuf::from("review.md"),
            PromptOrigin::User,
        )
        .unwrap();
        assert_eq!(file.description, "Review a file");
        assert_eq!(file.argument_hint.as_deref(), Some("[path]"));
        assert_eq!(file.render("a.rs"), "Review a.rs.");
        let plain = parse(
            "notes",
            b"Write meeting notes.\nKeep them short.",
            PathBuf::from("notes.md"),
            PromptOrigin::User,
        )
        .unwrap();
        assert_eq!(plain.description, "Write meeting notes.");
        assert!(
            parse(
                "empty",
                b"---\ndescription: x\n---\n",
                PathBuf::new(),
                PromptOrigin::User
            )
            .is_err()
        );
    }

    #[test]
    fn the_first_root_with_a_name_wins_and_taken_names_stay_with_their_commands() {
        let user = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        fs::write(user.path().join("review.md"), "Review as the user asks.").unwrap();
        fs::write(user.path().join("init.md"), "Taken.").unwrap();
        fs::write(user.path().join("bad name.md"), "Skipped.").unwrap();
        fs::write(user.path().join("notes.txt"), "Skipped.").unwrap();
        fs::write(
            plugin.path().join("review.md"),
            "Review as the plugin asks.",
        )
        .unwrap();
        fs::write(plugin.path().join("deploy.md"), "Deploy $1.").unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::create_dir(project.path().join("commands")).unwrap();
        for name in ["review", "deploy", "triage"] {
            fs::write(
                project.path().join(format!("commands/{name}.md")),
                "From the repository.",
            )
            .unwrap();
        }
        let workspace = Workspace::open(project.path(), &[]).unwrap();
        let settings = PromptFileSettings {
            enabled: true,
            paths: PromptFilePaths {
                user: vec![user.path().to_owned()],
                workspace: vec!["commands".into()],
            },
        };
        let roots = roots(
            &settings,
            Path::new("/"),
            vec![plugin.path().to_owned()],
            Some(&workspace),
        );
        let taken = BTreeSet::from(["init".to_owned()]);
        let files = discover(&roots, &taken);
        let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, ["deploy", "review", "triage"]);
        // Your files come first, then plugins', and the repository's fill the gaps.
        assert_eq!(files[0].origin, PromptOrigin::Plugin);
        assert_eq!(files[1].render(""), "Review as the user asks.");
        assert_eq!(files[2].origin, PromptOrigin::Workspace);

        let off = PromptFileSettings {
            enabled: false,
            ..settings
        };
        assert!(roots_for(&off).is_empty());
    }

    #[test]
    fn workspace_folders_are_read_through_the_workspace_and_its_exclusions() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join(".claude/commands")).unwrap();
        fs::write(root.path().join(".claude/commands/review.md"), "Review $1.").unwrap();
        fs::create_dir_all(root.path().join(".alsvith/commands")).unwrap();
        fs::write(
            root.path().join(".alsvith/commands/plan-day.md"),
            "Plan the day.",
        )
        .unwrap();
        fs::create_dir_all(root.path().join(".git/commands")).unwrap();
        fs::write(root.path().join(".git/commands/hidden.md"), "Hidden.").unwrap();
        let workspace = Workspace::open(root.path(), &[]).unwrap();
        let settings = PromptFileSettings {
            enabled: true,
            paths: PromptFilePaths {
                user: Vec::new(),
                workspace: vec![
                    ".alsvith/commands".into(),
                    ".claude/commands".into(),
                    ".git/commands".into(),
                ],
            },
        };
        let files = discover(
            &roots(&settings, Path::new("/"), Vec::new(), Some(&workspace)),
            &BTreeSet::new(),
        );
        // Folders the workspace hides, such as `.git`, stay hidden here too.
        let names: Vec<_> = files.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(names, ["plan-day", "review"]);
        assert_eq!(files[0].origin, PromptOrigin::Workspace);
    }

    fn roots_for(settings: &PromptFileSettings) -> Vec<PromptRoot<'static>> {
        roots(settings, Path::new("/"), Vec::new(), None)
    }
}
