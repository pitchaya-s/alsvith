use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use globset::{GlobBuilder, GlobMatcher};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::workspace::Workspace;

use super::append;

const MAX_PATTERN_BYTES: usize = 200;
const MAX_MATCHES: usize = 120;
const MAX_LINE_BYTES: usize = 400;
const MAX_COMPILED_BYTES: usize = 1024 * 1024;
pub(in crate::tools) const MAX_CONTEXT_LINES: usize = 5;
const SCAN_LIMITED: &str =
    "[scan limit reached. Narrow the directory to cover the remaining files]";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Search {
    query: String,
    #[serde(default)]
    directory: PathBuf,
    #[serde(default)]
    regex: bool,
    #[serde(default)]
    ignore_case: bool,
    glob: Option<String>,
    #[serde(default)]
    context: usize,
}

/// A validated search. The pattern and glob compile before the operator reviews the call.
pub(super) struct Scan {
    pub(super) directory: PathBuf,
    pub(super) query: String,
    pub(super) regex: bool,
    pub(super) ignore_case: bool,
    pub(super) context: usize,
    glob: Option<String>,
    matcher: Matcher,
    filter: PathFilter,
}

impl Scan {
    pub(super) fn new(request: Search) -> Result<Self> {
        ensure!(
            single_line(&request.query),
            "search query must be a nonempty line of at most {MAX_PATTERN_BYTES} bytes"
        );
        ensure!(
            request.context <= MAX_CONTEXT_LINES,
            "context accepts at most {MAX_CONTEXT_LINES} lines"
        );
        Ok(Self {
            matcher: Matcher::new(&request.query, request.regex, request.ignore_case)?,
            filter: PathFilter::new(request.glob.as_deref())?,
            directory: request.directory,
            query: request.query,
            regex: request.regex,
            ignore_case: request.ignore_case,
            context: request.context,
            glob: request.glob,
        })
    }

    pub(super) fn preview(&self) -> String {
        let mut preview = format!(
            "Find {} {:?}",
            if self.regex {
                "pattern"
            } else {
                "literal text"
            },
            self.query
        );
        if self.ignore_case {
            preview.push_str(", ignoring case");
        }
        if let Some(glob) = &self.glob {
            preview.push_str(&format!(", in files matching {glob:?}"));
        }
        if self.context > 0 {
            preview.push_str(&format!(", with {} context lines", self.context));
        }
        preview
    }

    pub(super) fn run(&self, workspace: &Workspace, cancel: &CancellationToken) -> Result<String> {
        let (paths, limited) = workspace.scan(&self.directory, cancel)?;
        let mut output = String::new();
        let mut remaining = MAX_MATCHES;
        let mut complete = true;
        for path in paths.iter().filter(|path| self.filter.selects(path)) {
            if cancel.is_cancelled() {
                bail!("search cancelled");
            }
            let Ok(text) = workspace.read(path) else {
                continue;
            };
            let lines: Vec<&str> = text.lines().collect();
            let mut hits: Vec<usize> = (0..lines.len())
                .filter(|&index| self.matcher.matches(lines[index]))
                .collect();
            if hits.is_empty() {
                continue;
            }
            let capped = hits.len() > remaining;
            hits.truncate(remaining);
            remaining -= hits.len();
            if !self.report(path, &lines, &hits, &mut output) {
                complete = false;
                break;
            }
            if capped || remaining == 0 {
                output.push_str("[match limit reached]");
                complete = false;
                break;
            }
        }
        if output.is_empty() {
            output.push_str("No matches in the scanned files");
        }
        if limited && complete {
            if !output.ends_with('\n') {
                output.push('\n');
            }
            output.push_str(SCAN_LIMITED);
        }
        Ok(output)
    }

    /// Append one file's matches, with any requested context, and report whether space remains.
    fn report(&self, path: &Path, lines: &[&str], hits: &[usize], output: &mut String) -> bool {
        let mut next_hit = 0;
        let mut printed = 0;
        while next_hit < hits.len() {
            let start = hits[next_hit].saturating_sub(self.context).max(printed);
            if self.context > 0 && !output.is_empty() && !append(output, "--\n") {
                return false;
            }
            let mut end = start;
            // Extend the group while the next match begins inside the trailing context.
            while next_hit < hits.len() && hits[next_hit] <= end + self.context {
                end = (hits[next_hit] + self.context + 1).min(lines.len());
                next_hit += 1;
            }
            for (index, text) in lines.iter().enumerate().take(end).skip(start) {
                let separator = if hits.binary_search(&index).is_ok() {
                    ':'
                } else {
                    '-'
                };
                let line = format!(
                    "{}{separator}{}{separator} {}\n",
                    path.display(),
                    index + 1,
                    clip(text)
                );
                if !append(output, &line) {
                    return false;
                }
            }
            printed = end;
        }
        true
    }
}

fn single_line(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_PATTERN_BYTES && !text.chars().any(char::is_control)
}

fn clip(line: &str) -> Cow<'_, str> {
    if line.len() <= MAX_LINE_BYTES {
        Cow::Borrowed(line)
    } else {
        let end = line.floor_char_boundary(MAX_LINE_BYTES);
        Cow::Owned(format!("{} [line truncated]", &line[..end]))
    }
}

enum Matcher {
    Literal(String),
    Pattern(Regex),
}

impl Matcher {
    fn new(query: &str, regex: bool, ignore_case: bool) -> Result<Self> {
        if !regex && !ignore_case {
            return Ok(Self::Literal(query.to_owned()));
        }
        let source = if regex {
            Cow::Borrowed(query)
        } else {
            Cow::Owned(regex::escape(query))
        };
        // The regex engine matches in linear time. The size limits bound compilation.
        RegexBuilder::new(&source)
            .case_insensitive(ignore_case)
            .size_limit(MAX_COMPILED_BYTES)
            .dfa_size_limit(MAX_COMPILED_BYTES)
            .build()
            .map(Self::Pattern)
            .map_err(|error| {
                let detail = error.to_string();
                let reason = detail.lines().last().unwrap_or_default();
                anyhow!(
                    "invalid regular expression: {}",
                    reason.trim_start_matches("error: ")
                )
            })
    }

    fn matches(&self, line: &str) -> bool {
        match self {
            Self::Literal(text) => line.contains(text.as_str()),
            Self::Pattern(pattern) => pattern.is_match(line),
        }
    }
}

/// Selects workspace-relative paths. A pattern without a separator matches file names.
pub(super) struct PathFilter(Option<(GlobMatcher, bool)>);

impl PathFilter {
    pub(super) fn new(glob: Option<&str>) -> Result<Self> {
        let Some(glob) = glob else {
            return Ok(Self(None));
        };
        ensure!(
            single_line(glob),
            "glob must be a nonempty line of at most {MAX_PATTERN_BYTES} bytes"
        );
        let pattern = glob.strip_prefix("./").unwrap_or(glob);
        let pattern = pattern.strip_prefix('/').unwrap_or(pattern);
        let matcher = GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .with_context(|| format!("invalid glob {glob:?}"))?
            .compile_matcher();
        Ok(Self(Some((matcher, !pattern.contains('/')))))
    }

    pub(super) fn selects(&self, path: &Path) -> bool {
        match &self.0 {
            None => true,
            Some((matcher, true)) => path.file_name().is_some_and(|name| matcher.is_match(name)),
            Some((matcher, false)) => matcher.is_match(path),
        }
    }

    pub(super) fn list(
        &self,
        workspace: &Workspace,
        directory: &Path,
        glob: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<String> {
        let (paths, limited) = workspace.scan(directory, cancel)?;
        let mut output = String::new();
        let mut complete = true;
        for path in paths.iter().filter(|path| self.selects(path)) {
            if !append(&mut output, &format!("{}\n", path.display())) {
                complete = false;
                break;
            }
        }
        if output.is_empty()
            && let Some(glob) = glob
        {
            output.push_str(&format!("No scanned files match {glob:?}\n"));
        }
        if limited && complete {
            output.push_str(SCAN_LIMITED);
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(arguments: serde_json::Value) -> Result<Scan> {
        Scan::new(serde_json::from_value(arguments)?)
    }

    fn report(scan: &Scan, text: &str) -> String {
        let lines: Vec<&str> = text.lines().collect();
        let hits: Vec<usize> = (0..lines.len())
            .filter(|&index| scan.matcher.matches(lines[index]))
            .collect();
        let mut output = String::new();
        assert!(scan.report(Path::new("notes.md"), &lines, &hits, &mut output));
        output
    }

    #[test]
    fn literal_queries_stay_literal_unless_a_pattern_is_requested() -> Result<()> {
        let text = "total (a.b)\ntotal aXb\nTOTAL (A.B)\n";
        let literal = scan(serde_json::json!({"query":"(a.b)"}))?;
        assert_eq!(report(&literal, text), "notes.md:1: total (a.b)\n");
        let folded = scan(serde_json::json!({"query":"(a.b)", "ignore_case":true}))?;
        assert_eq!(
            report(&folded, text),
            "notes.md:1: total (a.b)\nnotes.md:3: TOTAL (A.B)\n"
        );
        let pattern = scan(serde_json::json!({"query":"a.b$", "regex":true}))?;
        assert_eq!(report(&pattern, text), "notes.md:2: total aXb\n");
        assert_eq!(
            pattern.preview(),
            "Find pattern \"a.b$\"",
            "the review names the matching mode"
        );
        Ok(())
    }

    #[test]
    fn context_groups_merge_and_stay_inside_the_file() -> Result<()> {
        let text = "one\ntwo hit\nthree\nfour\nfive hit\nsix\nseven\neight\nnine\nten hit\n";
        let scan = scan(serde_json::json!({"query":"hit", "context":1}))?;
        assert_eq!(
            report(&scan, text),
            "notes.md-1- one\nnotes.md:2: two hit\nnotes.md-3- three\n\
             notes.md-4- four\nnotes.md:5: five hit\nnotes.md-6- six\n\
             --\nnotes.md-9- nine\nnotes.md:10: ten hit\n"
        );
        Ok(())
    }

    #[test]
    fn invalid_patterns_and_globs_fail_before_review() {
        for (arguments, message) in [
            (
                serde_json::json!({"query":"(open", "regex":true}),
                "invalid regular expression",
            ),
            (
                serde_json::json!({"query":"x", "glob":"src/[a"}),
                "invalid glob",
            ),
            (
                serde_json::json!({"query":"x", "context":6}),
                "at most 5 lines",
            ),
            (serde_json::json!({"query":"line\nbreak"}), "nonempty line"),
            (serde_json::json!({"query":"x", "glob":""}), "glob must be"),
        ] {
            let error = scan(arguments).err().expect("request should be rejected");
            assert!(error.to_string().contains(message), "{error:#}");
        }
        let error = scan(serde_json::json!({"query":r"\w{1000}{1000}", "regex":true}));
        assert!(error.is_err(), "oversized programs are refused");
    }

    #[test]
    fn globs_match_names_anywhere_or_anchored_paths() -> Result<()> {
        let names = PathFilter::new(Some("*.rs"))?;
        assert!(names.selects(Path::new("src/deep/lib.rs")));
        assert!(!names.selects(Path::new("src/lib.rs.orig")));
        let anchored = PathFilter::new(Some("./src/*.rs"))?;
        assert!(anchored.selects(Path::new("src/lib.rs")));
        assert!(!anchored.selects(Path::new("src/deep/lib.rs")));
        let recursive = PathFilter::new(Some("docs/**/*.{md,txt}"))?;
        assert!(recursive.selects(Path::new("docs/guides/tools.md")));
        assert!(recursive.selects(Path::new("docs/notes.txt")));
        assert!(!recursive.selects(Path::new("src/notes.txt")));
        assert!(PathFilter::new(None)?.selects(Path::new("any/file")));
        Ok(())
    }

    #[test]
    fn long_lines_are_clipped_on_a_character_boundary() {
        let line = "é".repeat(MAX_LINE_BYTES);
        let clipped = clip(&line);
        assert!(clipped.ends_with(" [line truncated]"));
        assert!(clipped.len() <= MAX_LINE_BYTES + " [line truncated]".len());
        assert_eq!(clip("short"), "short");
    }
}
