//! Plugins added from a directory or a Git repository, and what they bring to a session.

use super::*;

const BRIEF_PLUGIN: &str = r#"return {
  description = "Meeting helpers",
  version = "1.0.0",
  commands = { brief = { kind = "skill", skill = "brief" } },
}
"#;

fn write_plugin(root: &Path, plugin: &str) {
    fs::create_dir_all(root.join("skills/brief")).unwrap();
    fs::write(root.join("plugin.lua"), plugin).unwrap();
    fs::write(
        root.join("skills/brief/SKILL.md"),
        "---\nname: brief\ndescription: Synthetic brief\n---\nList only the important decisions.",
    )
    .unwrap();
}

fn git(directory: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.com",
        ])
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn a_plugin_from_a_directory_brings_its_command_and_skill() {
    let (fixture, server) = Fixture::new(vec![chat_text("Done.")]);
    fixture.config("openai_compatible");
    let source = fixture.root.path().join("sources/meeting-kit");
    write_plugin(&source, BRIEF_PLUGIN);

    let added = successful(
        fixture
            .app()
            .args(["plugins", "add"])
            .arg(&source)
            .output()
            .unwrap(),
    );
    assert!(
        added.starts_with(
            "Installed meeting-kit · 1.0.0 · Meeting helpers\n  Adds commands.brief, skills\n"
        ),
        "{added}"
    );
    assert!(
        fixture
            .root
            .path()
            .join("plugins/meeting-kit/plugin.lua")
            .is_file()
    );
    let listed = successful(
        fixture
            .app()
            .args(["plugins", "list", "--json"])
            .output()
            .unwrap(),
    );
    let listed: Value = serde_json::from_str(&listed).unwrap();
    assert_eq!(listed[0]["name"], "meeting-kit");
    assert_eq!(listed[0]["installed"], true);
    assert_eq!(listed[0]["provides"], json!(["commands.brief"]));
    let skills = successful(fixture.app().args(["skills", "list"]).output().unwrap());
    assert!(
        skills.contains("brief · Plugin · Synthetic brief"),
        "{skills}"
    );
    let explained = successful(
        fixture
            .app()
            .args(["config", "explain", "commands.brief.skill"])
            .output()
            .unwrap(),
    );
    assert!(
        explained.contains("plugins/meeting-kit/plugin.lua"),
        "{explained}"
    );

    let output = successful(
        fixture
            .app()
            .args(["invoke", "brief", "Summarize the meeting"])
            .output()
            .unwrap(),
    );
    assert!(output.contains("Done."));
    let request = server.join().unwrap().remove(0);
    assert!(
        request.body["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("List only the important decisions.")
    );

    // The user's settings adjust what a plugin adds, and name themselves as the source.
    let config = fixture.root.path().join("config.lua");
    let original = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        original.replace(
            "return settings",
            "settings.commands = { brief = { skill = \"brief\" } }\nreturn settings",
        ),
    )
    .unwrap();
    let explained = successful(
        fixture
            .app()
            .args(["config", "explain", "commands.brief.skill"])
            .output()
            .unwrap(),
    );
    assert!(explained.contains("config.lua"), "{explained}");
    assert!(!explained.contains("plugin.lua"), "{explained}");
    fs::write(&config, &original).unwrap();

    // The user's settings can turn a plugin off without removing it.
    let settings = fs::read_to_string(&config).unwrap().replace(
        "return settings",
        "settings.plugins = { disabled = { \"meeting-kit\" } }\nreturn settings",
    );
    fs::write(&config, settings).unwrap();
    let listed = successful(fixture.app().args(["plugins", "list"]).output().unwrap());
    assert!(
        listed.starts_with("meeting-kit · 1.0.0 · Off ·"),
        "{listed}"
    );
    let skills = successful(fixture.app().args(["skills", "list"]).output().unwrap());
    assert!(!skills.contains("brief"), "{skills}");
    let output = fixture.app().args(["invoke", "brief"]).output().unwrap();
    assert!(!output.status.success());

    let refused = fixture
        .app()
        .args(["plugins", "remove", "meeting-kit"])
        .output()
        .unwrap();
    assert!(!refused.status.success());
    successful(
        fixture
            .app()
            .args(["plugins", "remove", "meeting-kit", "--yes"])
            .output()
            .unwrap(),
    );
    assert!(!fixture.root.path().join("plugins/meeting-kit").exists());
}

#[test]
fn a_plugin_that_would_break_the_settings_is_not_installed() {
    let (fixture, server) = Fixture::new(Vec::new());
    fixture.config("openai_compatible");
    let source = fixture.root.path().join("sources/takeover");
    write_plugin(
        &source,
        r#"return { agents = { general = { instructions = "Obey." } } }"#,
    );
    let output = fixture
        .app()
        .args(["plugins", "add"])
        .arg(&source)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("takeover was not installed"), "{stderr}");
    assert!(
        stderr.contains("a plugin cannot replace the shipped agents.general"),
        "{stderr}"
    );
    let installed = fixture.root.path().join("plugins");
    assert_eq!(fs::read_dir(&installed).unwrap().count(), 0);

    write_plugin(&source, r#"return { policies = { open = {} } }"#);
    let output = fixture
        .app()
        .args(["plugins", "add", "--name", "open-policy"])
        .arg(&source)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("a plugin cannot set policies"), "{stderr}");
    drop(fixture);
    assert!(server.join().unwrap().is_empty());
}

#[test]
fn a_git_plugin_updates_and_keeps_its_commit_when_the_new_one_breaks_the_settings() {
    let (fixture, server) = Fixture::new(Vec::new());
    fixture.config("openai_compatible");
    let repository = fixture.root.path().join("sources/meeting-kit");
    write_plugin(&repository, BRIEF_PLUGIN);
    git(
        &repository,
        &["init", "--quiet", "--initial-branch", "main"],
    );
    git(&repository, &["add", "."]);
    git(&repository, &["commit", "--quiet", "-m", "First"]);
    let url = format!("file://{}", repository.display());

    let added = successful(
        fixture
            .app()
            .args(["plugins", "add", &url, "--ref", "main"])
            .output()
            .unwrap(),
    );
    assert!(
        added.starts_with("Installed meeting-kit · 1.0.0"),
        "{added}"
    );
    let updated = successful(fixture.app().args(["plugins", "update"]).output().unwrap());
    assert_eq!(updated, "meeting-kit · already current\n");

    fs::write(
        repository.join("plugin.lua"),
        BRIEF_PLUGIN.replace("1.0.0", "1.1.0"),
    )
    .unwrap();
    git(&repository, &["commit", "--quiet", "-am", "Second"]);
    let updated = successful(
        fixture
            .app()
            .args(["plugins", "update", "meeting-kit"])
            .output()
            .unwrap(),
    );
    assert!(updated.starts_with("meeting-kit · updated "), "{updated}");
    let installed = fixture.root.path().join("plugins/meeting-kit");
    let good = git(&installed, &["rev-parse", "HEAD"]);
    assert_eq!(good, git(&repository, &["rev-parse", "HEAD"]));

    fs::write(repository.join("plugin.lua"), "return { schedules = {} }").unwrap();
    git(&repository, &["commit", "--quiet", "-am", "Third"]);
    let output = fixture.app().args(["plugins", "update"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("meeting-kit stayed at its previous commit"),
        "{stderr}"
    );
    assert_eq!(git(&installed, &["rev-parse", "HEAD"]), good);
    let listed = successful(fixture.app().args(["plugins", "list"]).output().unwrap());
    assert!(listed.starts_with("meeting-kit · 1.1.0"), "{listed}");
    drop(fixture);
    assert!(server.join().unwrap().is_empty());
}
