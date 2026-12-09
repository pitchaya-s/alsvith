//! Reading the picture on the clipboard with the commands in `ui.paste.picture_commands`.

use std::{io, process::Stdio, time::Duration};

use alsvith_core::MAX_IMAGE_FILE_BYTES;
use alsvith_local::session::picture_type;
use anyhow::{Result, bail};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};

/// How long one command may take to print the picture.
const TIMEOUT: Duration = Duration::from_secs(5);

/// What one command gave.
enum Attempt {
    Picture(Vec<u8>),
    /// The program is not installed.
    Missing,
    Failed(String),
}

/// Runs the commands in order and returns the first picture one of them prints.
pub(super) async fn read(commands: &[Vec<String>]) -> Result<Vec<u8>> {
    if commands.is_empty() {
        bail!("Set ui.paste.picture_commands to paste pictures from the clipboard");
    }
    let mut missing = Vec::new();
    let mut failures = Vec::new();
    for argv in commands {
        let Some((program, arguments)) = argv.split_first() else {
            continue;
        };
        match attempt(program, arguments).await {
            Attempt::Picture(data) => return Ok(data),
            Attempt::Missing => missing.push(program.as_str()),
            Attempt::Failed(reason) => failures.push(format!("{program}: {reason}")),
        }
    }
    if failures.is_empty() {
        bail!(
            "No clipboard program found. Install {}, or set ui.paste.picture_commands",
            missing.join(" or ")
        );
    }
    bail!("No picture on the clipboard. {}", failures.join("; "))
}

async fn attempt(program: &str, arguments: &[String]) -> Attempt {
    let child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Attempt::Missing,
        Err(error) => return Attempt::Failed(format!("did not start: {error}")),
    };
    let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
        return Attempt::Failed("its output could not be read".into());
    };
    let collected = timeout(TIMEOUT, async {
        let mut data = Vec::new();
        let mut errors = Vec::new();
        let mut stdout = stdout.take(MAX_IMAGE_FILE_BYTES as u64 + 1);
        let mut stderr = stderr.take(4096);
        let (read, _) = tokio::join!(
            stdout.read_to_end(&mut data),
            stderr.read_to_end(&mut errors),
        );
        read?;
        if data.len() > MAX_IMAGE_FILE_BYTES {
            // Dropping the child stops it.
            return Ok((data, errors, None));
        }
        Ok::<_, io::Error>((data, errors, Some(child.wait().await?)))
    })
    .await;
    let (data, errors, status) = match collected {
        Ok(Ok(collected)) => collected,
        Ok(Err(error)) => return Attempt::Failed(error.to_string()),
        Err(_) => {
            return Attempt::Failed(format!("gave no picture in {} seconds", TIMEOUT.as_secs()));
        }
    };
    let Some(status) = status else {
        return Attempt::Failed("the picture is larger than 5 MiB".into());
    };
    let reason = String::from_utf8_lossy(&errors)
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(120).collect::<String>());
    if !status.success() {
        return Attempt::Failed(reason.unwrap_or_else(|| match status.code() {
            Some(code) => format!("exited with status {code}"),
            None => "was stopped by a signal".into(),
        }));
    }
    if data.is_empty() {
        return Attempt::Failed(reason.unwrap_or_else(|| "printed nothing".into()));
    }
    if picture_type(&data).is_none() {
        return Attempt::Failed(
            "printed something that is not a PNG, JPEG, GIF or WebP picture".into(),
        );
    }
    Attempt::Picture(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Vec<String> {
        vec!["sh".into(), "-c".into(), script.into()]
    }

    #[tokio::test]
    async fn the_first_command_that_prints_a_picture_is_used() {
        let png = "printf '\\211PNG\\r\\n\\032\\n\\0\\0\\0\\rIHDR'";
        let data = read(&[
            vec!["alsvith-missing-clipboard-program".into()],
            shell("echo 'Nothing is copied' >&2; exit 1"),
            shell("echo plain text"),
            shell(png),
            shell("exit 9"),
        ])
        .await
        .unwrap();
        assert!(data.starts_with(b"\x89PNG\r\n\x1a\n"));
    }

    #[tokio::test]
    async fn failures_say_what_each_command_reported() {
        let error = read(&[
            shell("echo 'Nothing is copied' >&2; exit 1"),
            shell("exit 3"),
            shell("true"),
            shell("echo plain text"),
        ])
        .await
        .unwrap_err()
        .to_string();
        assert_eq!(
            error,
            "No picture on the clipboard. sh: Nothing is copied; sh: exited with status 3; \
             sh: printed nothing; sh: printed something that is not a PNG, JPEG, GIF or WebP picture"
        );
        let error = read(&[vec!["alsvith-missing-clipboard-program".into()]])
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "No clipboard program found. Install alsvith-missing-clipboard-program, or set ui.paste.picture_commands"
        );
        assert!(read(&[]).await.is_err());
    }
}
