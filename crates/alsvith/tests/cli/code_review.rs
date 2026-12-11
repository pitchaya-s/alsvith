use super::{worktrees::git, *};

fn init(root: &Path) {
    git(root, &["init", "--quiet", "--initial-branch=main"]);
    git(root, &["config", "user.name", "Alsvith"]);
    git(root, &["config", "user.email", "alsvith@example.invalid"]);
}

fn commit(root: &Path, title: &str) -> String {
    git(root, &["add", "--all"]);
    git(
        root,
        &["-c", "commit.gpgsign=false", "commit", "-qm", title],
    );
    git(root, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn run(fixture: &Fixture, workspace: &Path, arguments: &[&str]) -> Output {
    fixture
        .app()
        .arg("--workspace")
        .arg(workspace)
        .args(arguments)
        .output()
        .unwrap()
}

fn patch_from(request: &Request) -> &str {
    request.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .find(|message| message["role"] == "user")
        .unwrap()["content"]
        .as_str()
        .unwrap()
}

#[test]
fn working_review_collects_only_permitted_diffs_and_cannot_run_effects() {
    let (fixture, provider) = Fixture::new(vec![
        chat_call(
            "files_edit",
            json!({"path":"fixture.md","text":"An unexpected edit"}),
            true,
        ),
        chat_call(
            "process_run",
            json!({"argv":["touch","review-process-marker"]}),
            true,
        )
        .replace("call_demo", "call_process"),
        chat_text("P1: Verify the input before using it."),
    ]);
    let config = fixture.config("openai_compatible");
    let settings = fs::read_to_string(&config).unwrap().replace("return settings", r#"
settings.policies = { active = {
  workspace_read = 'allow', workspace_edit = 'allow', process = 'allow', process_mode = 'workspace',
  public_fetch = 'allow', integration = 'allow',
  workspace_paths = {
    { pattern = 'restricted.md', read = 'deny' },
    { pattern = 'ask.md', read = 'ask' },
  },
} }
settings.profiles.general.policy = 'active'
settings.agents.general.delegation = { profiles = { 'research' } }
settings.profiles.research = { agent = 'general', provider = 'fixture' }
settings.execution = { checks = {
  before_turn = { { name = 'before', argv = { 'touch', 'review-precheck-marker' } } },
  before_finish = { { name = 'after', when = 'always', argv = { 'touch', 'review-finish-marker' } } },
} }
return settings
"#);
    fs::write(config, settings).unwrap();

    let root = fixture.workspace();
    let selected = root.join("pkg");
    fs::create_dir(&selected).unwrap();
    init(&root);
    fs::write(root.join(".gitignore"), "ignored.md\n").unwrap();
    fs::write(
        root.join(".gitattributes"),
        "pkg/fixture.md filter=review-fixture\n",
    )
    .unwrap();
    fs::write(root.join("outside.md"), "Outside original.\n").unwrap();
    fs::write(selected.join("fixture.md"), "Original note.\n").unwrap();
    fs::write(selected.join("restricted.md"), "DENIED_BASE\n").unwrap();
    let tip = commit(&root, "Initial files");
    fs::write(selected.join("fixture.md"), "Staged note.\n").unwrap();
    git(&root, &["add", "pkg/fixture.md"]);
    fs::write(selected.join("fixture.md"), "Working note.\n").unwrap();
    fs::write(selected.join("restricted.md"), "DENIED_CURRENT\n").unwrap();
    fs::write(selected.join("ask.md"), "ASK_CONTENT\n").unwrap();
    fs::write(selected.join("ignored.md"), "IGNORED_CONTENT\n").unwrap();
    fs::write(selected.join(".env.fixture"), "PROTECTED_CONTENT\n").unwrap();
    fs::write(selected.join(":(glob)*.md"), "Literal untracked note.\n").unwrap();
    fs::write(selected.join("binary.dat"), b"\0BINARY_CONTENT").unwrap();
    fs::write(root.join("outside.md"), "OUTSIDE_CONTENT\n").unwrap();
    git(
        &root,
        &[
            "config",
            "filter.review-fixture.clean",
            "touch review-filter-marker; cat",
        ],
    );
    git(
        &root,
        &["config", "diff.external", "touch review-diff-marker"],
    );
    let index = fs::read(root.join(".git/index")).unwrap();

    let output = successful(run(
        &fixture,
        &selected,
        &[
            "code-review",
            "--json",
            "--focus",
            "Check input validation.",
        ],
    ));
    let events = events(output.as_bytes());
    let results: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "tool_finished")
        .map(|event| event["result"]["status"].as_str().unwrap())
        .collect();
    assert_eq!(results, ["denied", "denied"]);
    let requests = provider.join().unwrap();
    let scope = patch_from(&requests[0]);
    for expected in [
        "Staged changes",
        "Unstaged changes",
        "Untracked files",
        "+Staged note.",
        "-Staged note.",
        "+Working note.",
        "+Literal untracked note.",
        "Review coverage is partial",
        "Check input validation.",
    ] {
        assert!(scope.contains(expected), "missing {expected}: {scope}");
    }
    for withheld in [
        "DENIED_",
        "restricted.md",
        "ask.md",
        "ASK_CONTENT",
        "IGNORED_CONTENT",
        "PROTECTED_CONTENT",
        "OUTSIDE_CONTENT",
        "BINARY_CONTENT",
    ] {
        assert!(!scope.contains(withheld), "leaked {withheld}: {scope}");
    }
    let advertised: Vec<_> = requests[0].body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["function"]["name"].as_str().unwrap())
        .collect();
    assert!(advertised.contains(&"files_read"));
    assert!(
        advertised.iter().all(|name| matches!(
            *name,
            "files_read" | "files_list" | "files_search" | "code_outline" | "git_inspect"
        )),
        "{advertised:?}"
    );
    assert_eq!(
        fs::read_to_string(selected.join("fixture.md")).unwrap(),
        "Working note.\n"
    );
    assert_eq!(fs::read(root.join(".git/index")).unwrap(), index);
    assert_eq!(git(&root, &["rev-parse", "HEAD"]).trim(), tip);
    for marker in [
        "review-process-marker",
        "review-precheck-marker",
        "review-finish-marker",
        "review-filter-marker",
        "review-diff-marker",
    ] {
        assert!(
            !root.join(marker).exists() && !selected.join(marker).exists(),
            "{marker}"
        );
    }
}

#[test]
fn branch_and_commit_review_use_the_selected_git_trees() {
    let (fixture, provider) = Fixture::new(vec![
        chat_text("Branch reviewed."),
        chat_text("Root commit reviewed."),
    ]);
    fixture.config("openai_compatible");
    let root = fixture.workspace();
    let selected = root.join("pkg");
    fs::create_dir(&selected).unwrap();
    init(&root);
    let file = selected.join("fixture.md");
    fs::write(&file, "ROOT_VERSION\n").unwrap();
    fs::write(root.join("outside.md"), "EXCLUDED_OUTSIDE\n").unwrap();
    let start = commit(&root, "Start");
    git(&root, &["switch", "-qc", "feature"]);
    fs::write(&file, "FEATURE_VERSION\n").unwrap();
    let feature = commit(&root, "Feature");
    git(&root, &["switch", "-q", "main"]);
    fs::write(&file, "BASE_SIDE_VERSION\n").unwrap();
    commit(&root, "Different main change");
    git(&root, &["switch", "-q", "feature"]);
    fs::write(&file, "DIRTY_VERSION\n").unwrap();

    successful(run(&fixture, &selected, &["code-review", "--base", "main"]));
    successful(run(
        &fixture,
        &selected,
        &["code-review", "--commit", &start],
    ));
    let requests = provider.join().unwrap();
    let branch = patch_from(&requests[0]);
    assert!(branch.contains(&format!("merge base {start} to {feature}")));
    assert!(
        branch.contains("-ROOT_VERSION") && branch.contains("+FEATURE_VERSION"),
        "{branch}"
    );
    let first = patch_from(&requests[1]);
    assert!(
        first.contains("--- /dev/null") && first.contains("+ROOT_VERSION"),
        "{first}"
    );
    assert!(!first.contains("FEATURE_VERSION"));
    for patch in [branch, first] {
        for other in [
            "BASE_SIDE_VERSION",
            "DIRTY_VERSION",
            "EXCLUDED_OUTSIDE",
            "pkg/fixture.md",
        ] {
            assert!(!patch.contains(other), "{other}: {patch}");
        }
    }
}

#[test]
fn unborn_reviews_show_the_index_and_working_versions_and_retry_idempotently() {
    let (fixture, provider) = Fixture::new(vec![chat_text("Initial changes reviewed.")]);
    fixture.config("openai_compatible");
    let root = fixture.workspace();
    init(&root);
    let file = root.join("fixture.md");
    fs::write(&file, "INITIAL_INDEX\n").unwrap();
    git(&root, &["add", "fixture.md"]);
    fs::write(&file, "INITIAL_WORKING\n").unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let command = ["code-review", "--request-id", &id];
    assert!(successful(run(&fixture, &root, &command)).contains("Initial changes reviewed."));
    fs::write(&file, "AFTER_REVIEW\n").unwrap();
    successful(run(&fixture, &root, &command));
    let requests = provider.join().unwrap();
    let patch = patch_from(&requests[0]);
    assert!(
        patch.contains("+INITIAL_INDEX") && patch.contains("+INITIAL_WORKING"),
        "{patch}"
    );
}
