use std::{env, io::Write, path::Path, process::Stdio, time::Duration};

use anyhow::{Context, Result, ensure};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
    time::timeout,
};

use super::TOKEN_URL;
use crate::accounts::local::valid_token;

const SCOPES: &str = concat!(
    "https://www.googleapis.com/auth/cloud-platform,",
    "https://www.googleapis.com/auth/generative-language.retriever"
);
const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);
const TOKEN_TIMEOUT: Duration = Duration::from_secs(25);
const CONFIG_TIMEOUT: Duration = Duration::from_secs(10);
const OUTPUT_LIMIT: usize = 64 * 1024;

pub(super) async fn login(
    config: &Path,
    client: &Path,
    no_browser: bool,
    terminal: bool,
) -> Result<()> {
    ensure_user_credentials(config).await?;
    let mut command = command(config)?;
    command
        .args([
            "auth",
            "application-default",
            "login",
            "--scopes",
            SCOPES,
            "--client-id-file",
        ])
        .arg(client);
    if no_browser {
        command.arg("--no-browser");
    } else {
        // These are used to open the authorization page in the desktop session.
        for name in [
            "DISPLAY",
            "WAYLAND_DISPLAY",
            "XDG_RUNTIME_DIR",
            "XDG_CURRENT_DESKTOP",
            "DBUS_SESSION_BUS_ADDRESS",
            "XAUTHORITY",
        ] {
            if let Some(value) = env::var_os(name) {
                command.env(name, value);
            }
        }
    }
    if !terminal {
        command.arg("--quiet");
    }
    run(command, terminal, LOGIN_TIMEOUT)
        .await
        .context("Google sign-in failed")?;
    Ok(())
}

pub(super) async fn access_token(config: &Path, adc: &Path) -> Result<String> {
    ensure_user_credentials(config).await?;
    let mut command = command(config)?;
    command.env("GOOGLE_APPLICATION_CREDENTIALS", adc).args([
        "auth",
        "application-default",
        "print-access-token",
        "--scopes",
        SCOPES,
        "--quiet",
        "--format=value(token)",
        "--verbosity=error",
    ]);
    let output = run(command, false, TOKEN_TIMEOUT)
        .await
        .context("Google access token refresh failed. Sign in again if consent expired")?;
    parse_token(&output)
}

async fn ensure_user_credentials(config: &Path) -> Result<()> {
    // Cloud SDK loads installation-wide properties alongside CLOUDSDK_CONFIG.
    // Refuse impersonation before the ADC command can change the principal.
    let mut command = command(config)?;
    command.args([
        "config",
        "get-value",
        "auth/impersonate_service_account",
        "--format=value(.)",
        "--quiet",
    ]);
    let output = run(command, false, CONFIG_TIMEOUT)
        .await
        .context("check the gcloud installation for service account impersonation")?;
    ensure!(
        output.iter().all(u8::is_ascii_whitespace),
        "Google OAuth requires a gcloud installation with service account impersonation unset"
    );
    Ok(())
}

fn command(config: &Path) -> Result<Command> {
    ensure!(
        cfg!(unix),
        "Google sign-in requires a directly executable gcloud launcher on Unix"
    );
    let host_path = env::var_os("PATH").context("gcloud requires PATH")?;
    let path = env::join_paths(env::split_paths(&host_path).filter(|path| path.is_absolute()))?;
    ensure!(
        !path.is_empty(),
        "gcloud requires an absolute directory on PATH"
    );
    let mut command = Command::new("gcloud");
    command
        .env_clear()
        .env("PATH", path)
        .env("CLOUDSDK_CONFIG", config)
        .env("CLOUDSDK_CORE_DISABLE_USAGE_REPORTING", "true")
        .env("CLOUDSDK_CORE_DISABLE_FILE_LOGGING", "true")
        .env("CLOUDSDK_CORE_LOG_HTTP", "false")
        .env("CLOUDSDK_CORE_PRINT_HANDLED_TRACEBACKS", "false")
        .env("CLOUDSDK_CORE_TRACE_TOKEN", "")
        .env("CLOUDSDK_CORE_VERBOSITY", "warning")
        .env("CLOUDSDK_CORE_USER_OUTPUT_ENABLED", "true")
        .env("CLOUDSDK_CORE_UNIVERSE_DOMAIN", "googleapis.com")
        .env("CLOUDSDK_AUTH_TOKEN_HOST", TOKEN_URL)
        .env("CLOUDSDK_AUTH_DISABLE_CODE_VERIFIER", "false")
        .env("PYTHONUNBUFFERED", "1")
        .current_dir(config);
    Ok(command)
}

#[derive(Clone, Copy)]
enum Output {
    Capture,
    Discard,
    Terminal,
}

async fn run(mut command: Command, login: bool, deadline: Duration) -> Result<Vec<u8>> {
    // Keep gcloud in the caller's foreground process group for terminal Ctrl+C.
    // Dropping the future also kills the child when the caller handles cancellation.
    let mut child = command
        .stdin(if login {
            Stdio::inherit()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("start gcloud. Install the Google Cloud CLI and add gcloud to PATH")?;
    let stdout = child.stdout.take().context("capture gcloud stdout")?;
    let stderr = child.stderr.take().context("capture gcloud stderr")?;
    let stdout_mode = if login {
        Output::Terminal
    } else {
        Output::Capture
    };
    let stderr_mode = if login {
        Output::Terminal
    } else {
        Output::Discard
    };

    let (output, _, status) = timeout(deadline, async {
        tokio::try_join!(
            read_output(stdout, stdout_mode),
            read_output(stderr, stderr_mode),
            async { Ok(child.wait().await?) },
        )
    })
    .await
    .context("gcloud timed out")??;
    ensure!(status.success(), "gcloud exited with {status}");
    Ok(output)
}

async fn read_output(mut reader: impl AsyncRead + Unpin, mode: Output) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    let mut seen = 0;
    let mut buf = [0; 4096];
    loop {
        let count = reader.read(&mut buf).await?;
        if count == 0 {
            return Ok(output);
        }
        seen += count;
        ensure!(seen <= OUTPUT_LIMIT, "gcloud output exceeds the size limit");
        match mode {
            Output::Capture => output.extend_from_slice(&buf[..count]),
            Output::Discard => {}
            Output::Terminal => {
                let chunk = buf[..count].to_vec();
                tokio::task::spawn_blocking(move || std::io::stderr().write_all(&chunk)).await??;
            }
        }
    }
}

fn parse_token(output: &[u8]) -> Result<String> {
    let line = output
        .strip_suffix(b"\r\n")
        .or_else(|| output.strip_suffix(b"\n"))
        .unwrap_or(output);
    let token = std::str::from_utf8(line).context("gcloud returned an invalid access token")?;
    let body = token.trim_end_matches('=');
    ensure!(
        valid_token(token)
            && !body.is_empty()
            && body.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'+' | b'/')
            }),
        "gcloud returned an invalid access token"
    );
    Ok(token.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn sdk_command_uses_private_config_without_overriding_home() -> Result<()> {
        use std::ffi::OsStr;

        let sdk = tempfile::tempdir()?;
        let command = command(sdk.path())?;
        let value = |name| {
            command
                .as_std()
                .get_envs()
                .find(|(key, _)| *key == name)
                .and_then(|(_, value)| value)
        };
        assert_eq!(value("CLOUDSDK_CONFIG"), Some(sdk.path().as_os_str()));
        assert_eq!(value("CLOUDSDK_CORE_LOG_HTTP"), Some(OsStr::new("false")));
        assert_eq!(
            value("CLOUDSDK_CORE_DISABLE_FILE_LOGGING"),
            Some(OsStr::new("true"))
        );
        assert_eq!(value("HOME"), None);
        assert_eq!(value("CODEX_HOME"), None);
        Ok(())
    }

    #[test]
    fn token_output_is_a_single_bearer_value() -> Result<()> {
        assert_eq!(parse_token(b"ya29.fixture-_.\r\n")?, "ya29.fixture-_.");
        assert_eq!(parse_token(b"fixture==")?, "fixture==");
        for invalid in [
            b"".as_slice(),
            b" token\n",
            b"token\nwarning\n",
            b"token\n\n",
            b"token\x1b",
            b"token:extra",
            b"token\xff",
        ] {
            assert!(parse_token(invalid).is_err());
        }
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn child_output_is_bounded_and_errors_hide_output() -> Result<()> {
        use std::{fs, os::unix::fs::PermissionsExt};

        let sdk = tempfile::tempdir()?;
        let fixture = sdk.path().join("gcloud-fixture");
        fs::write(
            &fixture,
            r#"#!/bin/sh
case "$1" in
    token)
        if read -r line; then exit 2; fi
        printf '%s\n' private-stderr-fixture >&2
        printf '%s\n' ya29.fixture
        ;;
    failure)
        printf '%s\n' private-stdout-fixture
        printf '%s\n' private-stderr-fixture >&2
        exit 23
        ;;
    large-stdout) printf '%65537s' x ;;
    large-stderr) printf '%65537s' x >&2 ;;
    slow)
        if [ -n "$2" ]; then printf '%s\n' "$$" > "$2"; fi
        exec sleep 10
        ;;
esac
"#,
        )?;
        fs::set_permissions(&fixture, fs::Permissions::from_mode(0o700))?;

        let fixture_command = |mode| {
            let mut command = Command::new(&fixture);
            command.arg(mode);
            command
        };
        let deadline = Duration::from_secs(3);
        let output = run(fixture_command("token"), false, deadline).await?;
        assert_eq!(parse_token(&output)?, "ya29.fixture");

        let error = run(fixture_command("failure"), false, deadline)
            .await
            .unwrap_err();
        let error = format!("{error:#}");
        assert!(error.contains("23"), "{error}");
        assert!(!error.contains("private-"), "{error}");

        for mode in ["large-stdout", "large-stderr"] {
            let error = run(fixture_command(mode), false, deadline)
                .await
                .unwrap_err();
            assert!(format!("{error:#}").contains("size limit"), "{error:#}");
        }
        let error = run(fixture_command("slow"), false, Duration::from_millis(50))
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("timed out"), "{error:#}");

        let pid_file = sdk.path().join("child.pid");
        let mut command = fixture_command("slow");
        command.arg(&pid_file);
        let running = tokio::spawn(run(command, false, Duration::from_secs(10)));
        let poll_interval = Duration::from_millis(10);
        let pid = timeout(deadline, async {
            loop {
                if let Ok(text) = fs::read_to_string(&pid_file)
                    && let Ok(pid) = text.trim().parse::<u32>()
                {
                    break pid;
                }
                tokio::time::sleep(poll_interval).await;
            }
        })
        .await?;
        running.abort();
        assert!(running.await.unwrap_err().is_cancelled());
        timeout(deadline, async {
            while Command::new("/bin/kill")
                .args(["-0", &pid.to_string()])
                .stderr(Stdio::null())
                .status()
                .await?
                .success()
            {
                tokio::time::sleep(poll_interval).await;
            }
            Ok::<_, std::io::Error>(())
        })
        .await??;
        Ok(())
    }
}
