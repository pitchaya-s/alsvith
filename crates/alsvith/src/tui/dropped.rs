//! Reading the file paths that a terminal pastes when files are dropped on it.
//!
//! Terminals quote a dropped path in different ways: inside single or double quotes, with
//! backslashes before spaces, or as a `file://` URL. Several dropped files arrive separated
//! by spaces.

use std::path::PathBuf;

/// The most files one paste attaches, which is the most a turn takes.
const MAX_FILES: usize = 8;

/// The absolute paths a paste consists of, or `None` when it holds anything else.
pub(super) fn paths(text: &str) -> Option<Vec<PathBuf>> {
    let text = text.trim();
    if text.is_empty() || text.contains('\n') || text.len() > 64 * 1024 {
        return None;
    }
    let paths = words(text)?
        .into_iter()
        .map(|word| match word.strip_prefix("file://") {
            Some(url) => file_url(url),
            None => Some(PathBuf::from(word)),
        })
        .collect::<Option<Vec<_>>>()?;
    (paths.len() <= MAX_FILES && paths.iter().all(|path| path.is_absolute())).then_some(paths)
}

/// Splits a line as a shell would, honouring quotes and backslashes.
fn words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        match character {
            ' ' | '\t' => words.extend(word.take()),
            '\'' => {
                let current = word.get_or_insert_default();
                loop {
                    match characters.next()? {
                        '\'' => break,
                        inner => current.push(inner),
                    }
                }
            }
            '"' => {
                let current = word.get_or_insert_default();
                loop {
                    match characters.next()? {
                        '"' => break,
                        '\\' => current.push(characters.next()?),
                        inner => current.push(inner),
                    }
                }
            }
            '\\' => word.get_or_insert_default().push(characters.next()?),
            other => word.get_or_insert_default().push(other),
        }
    }
    words.extend(word);
    Some(words)
}

/// The path of a local `file://` URL, after the scheme, with its escapes decoded.
fn file_url(rest: &str) -> Option<PathBuf> {
    let path = rest.strip_prefix("localhost").unwrap_or(rest);
    if !path.starts_with('/') {
        return None;
    }
    let mut bytes = Vec::with_capacity(path.len());
    let mut input = path.bytes();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let high = (input.next()? as char).to_digit(16)?;
            let low = (input.next()? as char).to_digit(16)?;
            bytes.push((high * 16 + low) as u8);
        } else {
            bytes.push(byte);
        }
    }
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Option<Vec<String>> {
        paths(text).map(|paths| {
            paths
                .into_iter()
                .map(|path| path.display().to_string())
                .collect()
        })
    }

    #[test]
    fn each_way_terminals_quote_a_dropped_file_gives_its_path() {
        let expected = Some(vec!["/home/user/My Pictures/chart.png".to_owned()]);
        assert_eq!(read("'/home/user/My Pictures/chart.png' "), expected);
        assert_eq!(read(r#""/home/user/My Pictures/chart.png""#), expected);
        assert_eq!(read(r"/home/user/My\ Pictures/chart.png"), expected);
        assert_eq!(read("file:///home/user/My%20Pictures/chart.png"), expected);
        assert_eq!(
            read("file://localhost/home/user/My%20Pictures/chart.png"),
            expected
        );
    }

    #[test]
    fn several_dropped_files_arrive_as_one_paste() {
        assert_eq!(
            read("'/tmp/a.png' '/tmp/b c.png' /tmp/d\\'s.gif"),
            Some(vec![
                "/tmp/a.png".to_owned(),
                "/tmp/b c.png".to_owned(),
                "/tmp/d's.gif".to_owned(),
            ])
        );
    }

    #[test]
    fn text_that_is_not_only_absolute_paths_is_left_as_text() {
        assert_eq!(read("Look at /tmp/a.png"), None);
        assert_eq!(read("chart.png"), None);
        assert_eq!(read("'/tmp/unterminated.png"), None);
        assert_eq!(read("/tmp/a.png\n/tmp/b.png"), None);
        assert_eq!(read("file://server/share/a.png"), None);
        assert_eq!(read("file:///tmp/broken%2.png"), None);
        assert_eq!(read("   "), None);
        let many = ["/tmp/a.png"; MAX_FILES + 1].join(" ");
        assert_eq!(read(&many), None);
    }
}
