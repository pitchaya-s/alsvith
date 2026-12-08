use std::path::{Path, PathBuf};

use alsvith_local::store::{Store, StoreReport};
use anyhow::Result;
use clap::Subcommand;

use crate::safe_text;

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Verify the session database and report its size.
    Check {
        /// Skip the slower comparison of indexes with their tables.
        #[arg(long)]
        quick: bool,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Save a consistent snapshot of every session to a new file.
    Backup {
        /// The file to create. An existing file is never overwritten.
        file: PathBuf,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Verify a backup, then replace the session database with it.
    Restore {
        /// A file written by `store backup`.
        file: PathBuf,
        /// Replace the current sessions. Without this flag the backup is only verified.
        #[arg(long)]
        yes: bool,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
}

/// Returns 1 when a check or a restore preview finds damage.
pub(crate) async fn run(data_dir: &Path, command: Command) -> Result<u8> {
    match command {
        Command::Check { quick, json } => {
            let report = Store::inspect(data_dir, quick)?;
            Ok(print_report(&report, json)?)
        }
        Command::Backup { file, json } => {
            let backup = Store::open(data_dir)?.backup(&file).await?;
            if json {
                println!("{}", serde_json::to_string(&backup)?);
            } else {
                println!(
                    "Saved {} to {} · {}",
                    sessions(backup.sessions),
                    safe_text(&backup.path.display().to_string()),
                    size(backup.bytes)
                );
                println!("SHA-256 {}", backup.sha256);
                println!("Provider accounts and stored keys are not part of a backup.");
            }
            Ok(0)
        }
        Command::Restore {
            file,
            yes: false,
            json,
        } => {
            let report = Store::inspect_backup(&file)?;
            let code = print_report(&report, json)?;
            if code == 0 && !json {
                println!("Pass --yes to replace the sessions in this data directory.");
            }
            Ok(code)
        }
        Command::Restore {
            file,
            yes: true,
            json,
        } => {
            let restored = Store::restore(data_dir, &file).await?;
            if json {
                println!("{}", serde_json::to_string(&restored)?);
            } else {
                println!(
                    "Restored {} · replaced {}",
                    sessions(restored.sessions),
                    sessions(restored.previous_sessions)
                );
                println!(
                    "Previous database saved at {}",
                    safe_text(&restored.previous.display().to_string())
                );
            }
            Ok(0)
        }
    }
}

fn print_report(report: &StoreReport, json: bool) -> Result<u8> {
    if json {
        println!("{}", serde_json::to_string(report)?);
    } else {
        println!(
            "Database: {}",
            safe_text(&report.database.display().to_string())
        );
        println!(
            "Size: {} · reclaimable {} · write-ahead log {}",
            size(report.bytes),
            size(report.reclaimable_bytes),
            size(report.write_ahead_log_bytes)
        );
        println!(
            "Contents: {} · {} events",
            sessions(report.sessions),
            report.events
        );
        if report.problems.is_empty() {
            println!("Integrity: ok");
        } else {
            println!("Integrity: {} problems", report.problems.len());
            for problem in &report.problems {
                println!("  {}", safe_text(problem));
            }
        }
    }
    Ok(u8::from(!report.problems.is_empty()))
}

fn sessions(count: u64) -> String {
    format!("{count} session{}", if count == 1 { "" } else { "s" })
}

fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_use_binary_units_and_counts_agree_in_number() {
        assert_eq!(size(0), "0 bytes");
        assert_eq!(size(1023), "1023 bytes");
        assert_eq!(size(1536), "1.5 KiB");
        assert_eq!(size(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(size(u64::MAX), "16777216.0 TiB");
        assert_eq!(sessions(1), "1 session");
        assert_eq!(sessions(0), "0 sessions");
    }
}
