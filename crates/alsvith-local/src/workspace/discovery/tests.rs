use std::{fs, os::unix::fs::symlink};

use super::*;

#[test]
fn discovery_uses_root_and_nested_ignore_patterns() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    for (path, text) in [
        (".gitignore", "/out/\n*.cache\n!excluded.md\n"),
        ("src/.gitignore", "!keep.cache\n/trace.md\n"),
        ("src/keep.cache", "useful fixture"),
        ("src/trace.md", "local trace"),
        ("src/deep/trace.md", "checked-in trace"),
        ("src/out/example.md", "source fixture"),
        ("other/keep.cache", "local cache"),
        ("out/nested/log.md", "build output"),
        ("excluded.md", "excluded"),
    ] {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap())?;
        fs::write(file, text)?;
    }
    let workspace = Workspace::open(root, &["excluded.md".into()])?;
    let cancel = CancellationToken::new();
    let found = workspace.find_sources("", 40, &cancel)?;
    assert!(!found.scan_limited);
    assert_eq!(
        found.paths,
        [
            ".gitignore",
            "src/.gitignore",
            "src/deep/trace.md",
            "src/keep.cache",
            "src/out/example.md"
        ]
        .map(PathBuf::from)
    );
    let (nested, _) = workspace.scan(Path::new("./other"), &cancel)?;
    assert!(nested.is_empty());
    let (ignored_subtree, _) = workspace.scan(Path::new("out/nested"), &cancel)?;
    assert!(ignored_subtree.is_empty());

    let ignored = Path::new("out/nested/log.md");
    assert_eq!(workspace.read(ignored)?, "build output");
    assert!(
        workspace
            .list(Path::new(""))?
            .contains(&ignored.to_path_buf())
    );
    assert!(
        workspace
            .checkpoint_paths(40, &cancel)?
            .contains(&ignored.to_path_buf())
    );

    let unfiltered = workspace.with_gitignore(false);
    let (paths, _) = unfiltered.scan(Path::new("out/nested"), &cancel)?;
    assert_eq!(paths, [ignored]);
    assert!(
        unfiltered
            .find_sources("excluded.md", 40, &cancel)?
            .paths
            .is_empty()
    );
    Ok(())
}

#[test]
fn discovery_reads_ignore_files_through_workspace_permissions() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let external = directory.path().join("ignore");
    let root = directory.path().join("workspace");
    fs::write(&external, "note.md\n")?;
    fs::create_dir(&root)?;
    fs::write(root.join("note.md"), "visible")?;
    let ignore = root.join(".gitignore");
    symlink(external, &ignore)?;
    let workspace = Workspace::open(&root, &[])?;
    let cancel = CancellationToken::new();
    assert_eq!(
        workspace.scan(Path::new(""), &cancel)?.0,
        [Path::new("note.md")]
    );

    fs::remove_file(&ignore)?;
    fs::write(ignore, "note.md\n")?;
    assert!(
        workspace
            .find_sources("note.md", 40, &cancel)?
            .paths
            .is_empty()
    );
    let workspace = Workspace::open(&root, &[".gitignore".into()])?;
    assert_eq!(
        workspace.scan(Path::new(""), &cancel)?.0,
        [Path::new("note.md")]
    );
    Ok(())
}
