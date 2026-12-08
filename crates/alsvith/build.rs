//! Records which commit and target the executable was built from, for `--version`.

use std::{env, path::Path, process::Command};

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    // The reflog changes on every commit and checkout. A source archive has none.
    let reflog = root.join(".git/logs/HEAD");
    if reflog.exists() {
        println!("cargo:rerun-if-changed={}", reflog.display());
    }
    let commit = Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .current_dir(&root)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|commit| commit.trim().to_owned())
        .filter(|commit| commit.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .unwrap_or_default();
    println!("cargo:rustc-env=ALSVITH_BUILD_COMMIT={commit}");
    println!(
        "cargo:rustc-env=ALSVITH_BUILD_TARGET={}",
        env::var("TARGET").unwrap_or_default()
    );
}
