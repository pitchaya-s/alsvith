use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    ActionArgs, BUILTIN_LAYOUTS, GridLayout, Keys, OnboardingSettings, actions::PickerDefaults,
    enabled_by_default, hooks, presentation,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ui {
    pub displays: super::Displays,
    pub theme: String,
    pub layout: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub layouts: BTreeMap<String, GridLayout>,
    pub input: String,
    pub mouse: bool,
    pub enhanced_keys: bool,
    pub editor: Option<Vec<String>>,
    pub shell: ShellEscape,
    pub paste: PasteSettings,
    pub mentions: MentionSettings,
    pub diff: DiffSettings,
    pub find: FindSettings,
    pub reading_width: Option<u16>,
    pub composer_lines: u16,
    pub keys: Keys,
    pub picker: PickerDefaults,
    pub reviews: PromptSettings,
    pub questions: PromptSettings,
    pub actions: BTreeMap<String, ActionBinding>,
    pub hooks: Vec<hooks::Hook>,
    pub presentation: presentation::Presentation,
    pub onboarding: OnboardingSettings,
    pub status: Statusline,
    pub tools: BTreeMap<String, Disclosure>,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            displays: Default::default(),
            theme: "terminal".into(),
            layout: "conversation".into(),
            layouts: BTreeMap::new(),
            input: "standard".into(),
            mouse: true,
            enhanced_keys: true,
            editor: None,
            shell: ShellEscape::default(),
            paste: PasteSettings::default(),
            mentions: MentionSettings::default(),
            diff: DiffSettings::default(),
            find: FindSettings::default(),
            reading_width: None,
            composer_lines: 7,
            keys: Keys::default(),
            picker: PickerDefaults::default(),
            reviews: PromptSettings::default(),
            questions: PromptSettings::default(),
            actions: BTreeMap::new(),
            hooks: Vec::new(),
            presentation: presentation::Presentation::default(),
            onboarding: OnboardingSettings::default(),
            status: Statusline::default(),
            tools: BTreeMap::new(),
        }
    }
}

/// Running a command of the user's own from the composer.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ShellEscape {
    pub enabled: bool,
    /// The start of a draft that marks the rest as a command.
    pub prefix: String,
    /// The program and leading arguments that take the command as their last argument.
    /// Without it the login shell runs the command.
    pub command: Option<Vec<String>>,
    /// Wait for Enter after the command so that its output can be read.
    pub pause: bool,
    /// Put the command's output in the draft, behind a placeholder, so that the next turn
    /// shows it to the model. The command then writes to a pipe rather than the terminal.
    pub share: bool,
    /// The placeholder for shared output, with `{command}` for the command and `{lines}` for
    /// the output's line count.
    pub share_placeholder: String,
}

impl Default for ShellEscape {
    fn default() -> Self {
        Self {
            enabled: true,
            prefix: "!".into(),
            command: None,
            pause: true,
            share: false,
            share_placeholder: "[Output of {command} +{lines} lines]".into(),
        }
    }
}

impl ShellEscape {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        let prefix = &self.prefix;
        anyhow::ensure!(
            !prefix.is_empty()
                && prefix.len() <= 8
                && !prefix.starts_with(|first: char| first.is_whitespace() || "/@".contains(first))
                && !prefix.chars().any(char::is_control),
            "ui.shell.prefix needs 1 to 8 bytes that start with neither a space, `/` nor `@`"
        );
        anyhow::ensure!(
            self.command.as_ref().is_none_or(|argv| {
                (1..=32).contains(&argv.len())
                    && !argv[0].trim().is_empty()
                    && argv
                        .iter()
                        .all(|part| part.len() <= 4096 && !part.chars().any(char::is_control))
            }),
            "ui.shell.command requires a bounded executable and arguments"
        );
        anyhow::ensure!(
            (1..=80).contains(&self.share_placeholder.chars().count())
                && !self.share_placeholder.chars().any(char::is_control),
            "ui.shell.share_placeholder needs 1 to 80 characters on one line"
        );
        Ok(())
    }
}

/// How `/find` lists the messages that match.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FindSettings {
    /// The most messages listed.
    pub limit: u32,
    /// List the newest messages first.
    pub newest_first: bool,
}

impl Default for FindSettings {
    fn default() -> Self {
        Self {
            limit: 200,
            newest_first: true,
        }
    }
}

impl FindSettings {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (1..=2000).contains(&self.limit),
            "ui.find.limit must be from 1 to 2000"
        );
        Ok(())
    }
}

/// What `/diff` shows.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DiffSettings {
    /// A program and arguments whose output is the diff, run in the workspace folder. Without
    /// it, Git compares the working tree with the last commit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    /// Show the files Git does not track yet as added.
    pub untracked: bool,
    /// The most bytes of the diff that are shown.
    pub max_bytes: usize,
}

impl Default for DiffSettings {
    fn default() -> Self {
        Self {
            command: None,
            untracked: true,
            max_bytes: 1024 * 1024,
        }
    }
}

impl DiffSettings {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.command.as_ref().is_none_or(|argv| {
                (1..=32).contains(&argv.len())
                    && !argv[0].trim().is_empty()
                    && argv
                        .iter()
                        .all(|part| part.len() <= 4096 && !part.chars().any(char::is_control))
            }),
            "ui.diff.command needs a program and up to 31 arguments on one line each"
        );
        anyhow::ensure!(
            (4096..=16 * 1024 * 1024).contains(&self.max_bytes),
            "ui.diff.max_bytes must be from 4096 to 16777216"
        );
        Ok(())
    }
}

/// What an `@` word in the composer offers besides workspace files.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct MentionSettings {
    /// Offer the resources of connected MCP servers as `@SERVER:NAME`.
    pub mcp_resources: bool,
    /// The placeholder for a resource's text in the draft, with `{mention}` for `SERVER:NAME`
    /// and `{lines}` for the text's line count.
    pub resource_placeholder: String,
}

impl Default for MentionSettings {
    fn default() -> Self {
        Self {
            mcp_resources: true,
            resource_placeholder: "[@{mention} +{lines} lines]".into(),
        }
    }
}

impl MentionSettings {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (1..=80).contains(&self.resource_placeholder.chars().count())
                && !self.resource_placeholder.chars().any(char::is_control),
            "ui.mentions.resource_placeholder needs 1 to 80 characters on one line"
        );
        Ok(())
    }
}

/// What a paste into the composer does besides inserting its text.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PasteSettings {
    /// File name extensions that are attached when a paste names only such files in the
    /// workspace, as a terminal does when files are dropped on it. Empty turns this off.
    pub attach_extensions: Vec<String>,
    /// A paste with more lines than this shows as a placeholder until it is sent. 0 turns
    /// placeholders off.
    pub collapse_lines: u16,
    /// The placeholder, with `{number}` for the paste's number in the draft and `{lines}` for
    /// its line count.
    pub placeholder: String,
    /// Commands that print the picture on the clipboard, tried in order until one does.
    pub picture_commands: Vec<Vec<String>>,
    /// What a pasted picture is called, with `{number}` for its number among the pictures
    /// waiting to be sent.
    pub picture_name: String,
}

impl Default for PasteSettings {
    fn default() -> Self {
        Self {
            attach_extensions: ["png", "jpg", "jpeg", "gif", "webp", "pdf"]
                .map(String::from)
                .into(),
            collapse_lines: 10,
            placeholder: "[Pasted text #{number} +{lines} lines]".into(),
            picture_commands: [
                &["wl-paste", "--type", "image"][..],
                &[
                    "xclip",
                    "-selection",
                    "clipboard",
                    "-target",
                    "image/png",
                    "-out",
                ],
            ]
            .map(|argv| argv.iter().map(|part| (*part).to_owned()).collect())
            .into(),
            picture_name: "pasted picture {number}".into(),
        }
    }
}

impl PasteSettings {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.attach_extensions.len() <= 32
                && self.attach_extensions.iter().all(|extension| {
                    (1..=16).contains(&extension.len())
                        && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
                }),
            "ui.paste.attach_extensions takes up to 32 extensions of letters and digits without the dot"
        );
        anyhow::ensure!(
            self.collapse_lines <= 10_000,
            "ui.paste.collapse_lines must be at most 10000"
        );
        anyhow::ensure!(
            (1..=80).contains(&self.placeholder.chars().count())
                && self.placeholder.contains("{number}")
                && !self.placeholder.chars().any(char::is_control),
            "ui.paste.placeholder needs 1 to 80 characters on one line, including {{number}}"
        );
        anyhow::ensure!(
            self.picture_commands.len() <= 8
                && self.picture_commands.iter().all(|argv| {
                    (1..=32).contains(&argv.len())
                        && !argv[0].trim().is_empty()
                        && argv
                            .iter()
                            .all(|part| part.len() <= 4096 && !part.chars().any(char::is_control))
                }),
            "ui.paste.picture_commands takes up to 8 commands, each a program and up to 31 arguments on one line"
        );
        anyhow::ensure!(
            (1..=60).contains(&self.picture_name.chars().count())
                && self.picture_name.contains("{number}")
                && !self.picture_name.chars().any(char::is_control),
            "ui.paste.picture_name needs 1 to 60 characters on one line, including {{number}}"
        );
        Ok(())
    }

    /// Whether a file with this name is attached when it is pasted.
    pub fn attaches(&self, path: &std::path::Path) -> bool {
        path.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                self.attach_extensions
                    .iter()
                    .any(|listed| listed.eq_ignore_ascii_case(extension))
            })
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PromptSettings {
    pub auto_open: PromptAutoOpen,
    pub placement: PromptPlacement,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptPlacement {
    #[default]
    Inline,
    Fullscreen,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptAutoOpen {
    #[default]
    Local,
    Always,
    Manual,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionBinding {
    pub action: String,
    pub args: Option<ActionArgs>,
    pub label: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default)]
    pub takes_argument: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
}

impl Ui {
    pub fn has_layout(&self, name: &str) -> bool {
        BUILTIN_LAYOUTS.contains(&name) || self.layouts.contains_key(name)
    }

    pub fn action_binding(&self, name: &str) -> Option<&ActionBinding> {
        self.actions
            .get(name)
            .filter(|binding| binding.enabled)
            .or_else(|| {
                self.actions.values().find(|binding| {
                    binding.enabled && binding.aliases.iter().any(|alias| alias == name)
                })
            })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Disclosure {
    Collapsed,
    Expanded,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Statusline {
    pub left: Vec<String>,
    pub center: Vec<String>,
    pub right: Vec<String>,
    /// Modules whose text is the first line a command of your own prints.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub commands: BTreeMap<String, StatusCommand>,
}

/// The status modules built into the terminal.
pub const STATUS_MODULES: &[&str] = &[
    "archive",
    "imported",
    "workspace",
    "branch",
    "profile",
    "agent",
    "policy",
    "mode",
    "run",
    "model",
    "effort",
    "context",
    "tasks",
    "processes",
    "todo",
    "usage",
    "tokens",
    "cost",
    "latency",
    "queue",
    "display",
];

/// A status module that shows what a command prints.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StatusCommand {
    /// The program and its arguments, started without a shell in the workspace folder.
    pub argv: Vec<String>,
    /// Seconds between runs.
    #[serde(default = "status_interval")]
    pub interval_seconds: u32,
    /// Seconds one run may take before it is stopped.
    #[serde(default = "status_timeout")]
    pub timeout_seconds: u32,
}

fn status_interval() -> u32 {
    10
}

fn status_timeout() -> u32 {
    2
}

impl Statusline {
    pub(crate) fn validate(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.commands.len() <= 16,
            "ui.status.commands accepts up to 16 commands"
        );
        for (name, command) in &self.commands {
            anyhow::ensure!(
                (1..=40).contains(&name.len())
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
                    && !STATUS_MODULES.contains(&name.as_str()),
                "ui.status.commands name {name:?} must be 1 to 40 letters, digits, hyphens or underscores and differ from the built-in modules"
            );
            anyhow::ensure!(
                (1..=32).contains(&command.argv.len())
                    && !command.argv[0].trim().is_empty()
                    && command
                        .argv
                        .iter()
                        .all(|part| part.len() <= 4096 && !part.chars().any(char::is_control)),
                "ui.status.commands.{name}.argv needs a program and up to 31 arguments on one line each"
            );
            anyhow::ensure!(
                (1..=3600).contains(&command.interval_seconds),
                "ui.status.commands.{name}.interval_seconds must be from 1 to 3600"
            );
            anyhow::ensure!(
                (1..=30).contains(&command.timeout_seconds),
                "ui.status.commands.{name}.timeout_seconds must be from 1 to 30"
            );
        }
        for name in self.left.iter().chain(&self.center).chain(&self.right) {
            anyhow::ensure!(
                STATUS_MODULES.contains(&name.as_str()) || self.commands.contains_key(name),
                "unknown statusline module {name:?}"
            );
        }
        Ok(())
    }

    /// Whether a module named `name` is shown in one of the three groups.
    pub fn shows(&self, name: &str) -> bool {
        self.left
            .iter()
            .chain(&self.center)
            .chain(&self.right)
            .any(|shown| shown == name)
    }
}

impl Default for Statusline {
    fn default() -> Self {
        Self {
            left: vec![
                "policy".into(),
                "archive".into(),
                "imported".into(),
                "workspace".into(),
                "profile".into(),
            ],
            center: vec!["run".into()],
            right: vec![
                "model".into(),
                "effort".into(),
                "context".into(),
                "todo".into(),
                "tasks".into(),
            ],
            commands: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    /// What the theme suits, shown beside its name in `/theme`.
    pub label: Option<String>,
    pub accent: Option<String>,
    pub muted: Option<String>,
    pub warning: Option<String>,
    pub success: Option<String>,
    pub danger: Option<String>,
    pub composer_background: Option<String>,
    pub composer_foreground: Option<String>,
    pub panel_background: Option<String>,
    pub panel_foreground: Option<String>,
    pub selection_background: Option<String>,
    pub selection_foreground: Option<String>,
    pub diff_added_background: Option<String>,
    pub diff_removed_background: Option<String>,
}

pub const UI_ACTIONS: &[&str] = &[
    "commands.open",
    "picker.move",
    "picker.accept",
    "picker.dismiss",
    "picker.clear_query",
    "picker.delete_query_char",
    "picker.toggle",
    "picker.cancel",
    "picker.organize",
    "picker.edit",
    "picker.reconnect",
    "session.new",
    "sessions.open",
    "provider.open",
    "model.open",
    "effort.open",
    "layout.open",
    "layout.reset",
    "display.open",
    "display.reset",
    "theme.open",
    "theme.reset",
    "profile.open",
    "agents.open",
    "agents.cycle",
    "agents.select",
    "policy.open",
    "policy.cycle",
    "review.open",
    "grants.open",
    "edits.open",
    "checkpoints.open",
    "checkpoint.save",
    "question.open",
    "plan.open",
    "tasks.open",
    "queue.open",
    "session.resume",
    "session.branch",
    "session.fork",
    "session.rewind",
    "session.timeline",
    "session.redo",
    "session.branches",
    "session.organize",
    "session.export",
    "session.import",
    "session.rename",
    "session.move",
    "session.tag",
    "session.untag",
    "session.archive",
    "session.unarchive",
    "session.steer",
    "session.plan",
    "session.pause",
    "session.continue",
    "source.attach",
    "source.clear",
    "config.reload",
    "application.quit",
    "editor.external",
    "shell.run",
    "transcript.copy",
    "transcript.find",
    "editor.complete_or_focus",
    "editor.submit",
    "memory.open",
    "memory.save",
    "context.open",
    "context.compact",
    "diff.open",
    "session.code_review",
    "picture.paste",
    "processes.open",
    "processes.stop",
    "history.open",
    "tools.open",
    "mcp.open",
    "skills.open",
    "skill.use",
    "workspace.open",
    "history.previous",
    "history.next",
    "editor.undo",
    "editor.redo",
    "editor.newline",
    "transcript.next",
    "transcript.previous",
    "transcript.scroll_up",
    "transcript.scroll_down",
    "transcript.page_up",
    "transcript.page_down",
    "transcript.first",
    "transcript.older_page",
    "transcript.newer_page",
    "transcript.follow",
    "transcript.toggle",
    "transcript.open_source",
    "focus.toggle",
    "panel.focus",
    "submap.leave",
    "submap.reset",
];

pub(super) const SUGGESTION_ACTIONS: &[&str] = &[
    "suggestions.previous",
    "suggestions.next",
    "suggestions.page_previous",
    "suggestions.page_next",
    "suggestions.accept",
    "suggestions.dismiss",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_lists_a_bounded_number_of_messages() {
        FindSettings::default().validate().unwrap();
        for limit in [0, 2001] {
            let settings = FindSettings {
                limit,
                ..FindSettings::default()
            };
            let error = settings.validate().unwrap_err().to_string();
            assert!(error.contains("ui.find.limit"), "{error}");
        }
    }

    #[test]
    fn status_commands_add_modules_under_names_of_their_own() {
        let command = |argv: &[&str]| StatusCommand {
            argv: argv.iter().map(|part| (*part).to_owned()).collect(),
            interval_seconds: 10,
            timeout_seconds: 2,
        };
        let mut status = Statusline::default();
        status.right.push("build".into());
        let error = status.validate().unwrap_err().to_string();
        assert!(
            error.contains("unknown statusline module \"build\""),
            "{error}"
        );
        status
            .commands
            .insert("build".into(), command(&["make", "status"]));
        status.left.push("branch".into());
        status.validate().unwrap();
        assert!(status.shows("build") && status.shows("branch") && !status.shows("usage"));

        for (name, invalid, reason) in [
            (
                "model",
                command(&["true"]),
                "differ from the built-in modules",
            ),
            ("two words", command(&["true"]), "letters, digits"),
            ("empty", command(&[" "]), "needs a program"),
            ("lines", command(&["echo", "a\nb"]), "needs a program"),
            (
                "slow",
                StatusCommand {
                    timeout_seconds: 31,
                    ..command(&["true"])
                },
                "timeout_seconds must be from 1 to 30",
            ),
            (
                "rare",
                StatusCommand {
                    interval_seconds: 0,
                    ..command(&["true"])
                },
                "interval_seconds must be from 1 to 3600",
            ),
        ] {
            let mut status = Statusline::default();
            status.commands.insert(name.into(), invalid);
            let error = status.validate().unwrap_err().to_string();
            assert!(error.contains(reason), "{name}: {error}");
        }
    }

    #[test]
    fn a_shell_prefix_cannot_shadow_commands_or_file_references() {
        let with_prefix = |prefix: &str| ShellEscape {
            prefix: prefix.into(),
            ..ShellEscape::default()
        };
        for prefix in ["!", "$ ", ">>", "run:"] {
            assert!(with_prefix(prefix).validate().is_ok(), "{prefix:?}");
        }
        for prefix in ["", " !", "/run", "@", "!\n", "123456789"] {
            assert!(with_prefix(prefix).validate().is_err(), "{prefix:?}");
        }
    }

    #[test]
    fn a_shell_program_needs_a_name_and_plain_arguments() {
        let with_command = |argv: &[&str]| ShellEscape {
            command: Some(argv.iter().map(|part| (*part).to_owned()).collect()),
            ..ShellEscape::default()
        };
        assert!(with_command(&["bash", "-lc"]).validate().is_ok());
        assert!(with_command(&["fish", "--command"]).validate().is_ok());
        for argv in [&[][..], &[" ", "-c"], &["sh", "-c\n"]] {
            assert!(with_command(argv).validate().is_err(), "{argv:?}");
        }
    }

    #[test]
    fn pasted_files_are_attached_by_listed_extension_in_any_case() {
        use std::path::Path;

        let shipped = PasteSettings::default();
        assert!(shipped.validate().is_ok());
        assert!(shipped.attaches(Path::new("/work/Chart.PNG")));
        assert!(shipped.attaches(Path::new("/work/photo.jpeg")));
        assert!(!shipped.attaches(Path::new("/work/notes.md")));
        assert!(!shipped.attaches(Path::new("/work/png")));
        let off = PasteSettings {
            attach_extensions: Vec::new(),
            ..PasteSettings::default()
        };
        assert!(off.validate().is_ok() && !off.attaches(Path::new("/work/chart.png")));
        for extensions in [vec![".png"], vec![""], vec!["tar.gz"], vec!["x"; 33]] {
            let settings = PasteSettings {
                attach_extensions: extensions.iter().map(|e| (*e).to_owned()).collect(),
                ..PasteSettings::default()
            };
            assert!(settings.validate().is_err(), "{extensions:?}");
        }
    }

    #[test]
    fn a_paste_placeholder_names_its_number_on_one_short_line() {
        let with = |placeholder: &str, collapse_lines| PasteSettings {
            placeholder: placeholder.into(),
            collapse_lines,
            ..PasteSettings::default()
        };
        assert!(with("<paste {number}>", 0).validate().is_ok());
        assert!(with("{number}: {lines} lines", 10_000).validate().is_ok());
        for (placeholder, lines) in [
            ("[Pasted {lines} lines]", 10),
            ("", 10),
            ("{number}\n", 10),
            (&"{number}".repeat(11), 10),
            ("{number}", 10_001),
        ] {
            assert!(
                with(placeholder, lines).validate().is_err(),
                "{placeholder:?}"
            );
        }
    }
}
