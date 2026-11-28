use super::*;
use crate::Git;

#[test]
fn unrelated_staged_files_are_not_committed() {
    let fixture = Fixture::new();
    let runner = FakeRunner(|command: &CommandSpec| {
        if args(command) == ["diff", "--cached", "--name-only", "-z"] {
            return Ok(CommandOutput::success(b"unrelated-secret.env\0".as_slice()));
        }
        Ok(git_response(command))
    });
    let error = Git::new(&runner)
        .commit_and_push(&fixture.repo, false)
        .unwrap_err();
    assert!(error.to_string().contains("Unrelated files"));
}

#[test]
fn git_add_only_lists_backup_files_and_valid_transcripts() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_test")]);
    for name in [
        ".gitignore",
        ".gitattributes",
        "other.rs",
        "tests/unit/example.rs",
        ".state.json",
        "target/secret.rs",
        "unknown-secret.env",
    ] {
        atomic_write(&fixture.repo.root().join(name), b"test\n").unwrap();
    }
    let selected = RefCell::new(Vec::new());
    let runner = FakeRunner(|command: &CommandSpec| {
        for arg in args(command) {
            if let Some(path) = arg.strip_prefix("--pathspec-from-file=") {
                selected.borrow_mut().extend(
                    std::fs::read_to_string(path)
                        .unwrap()
                        .split('\0')
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned),
                );
            }
        }
        Ok(git_response(command))
    });
    Git::new(&runner)
        .commit_and_push(&fixture.repo, false)
        .unwrap();
    let selected = selected.borrow();
    for name in [
        ".gitignore",
        ".gitattributes",
        crate::CONFIG_FILE,
        "index.json",
        "sessions/ses_test.json",
    ] {
        assert!(selected.contains(&name.into()));
    }
    for name in [
        ".state.json",
        ".lock",
        "sessions",
        "other.rs",
        "tests/unit/example.rs",
        "target/secret.rs",
        "unknown-secret.env",
    ] {
        assert!(!selected.contains(&name.into()));
    }
}

#[test]
fn foreign_fetch_or_push_urls_are_rejected_without_leaking_them() {
    let fixture = Fixture::new();
    for only_push in [false, true] {
        let runner = FakeRunner(|command: &CommandSpec| {
            let args = args(command);
            if args.starts_with(&["remote".into(), "get-url".into()])
                && (!only_push || args.contains(&"--push".into()))
            {
                return Ok(CommandOutput::success(
                    b"https://SECRET@example.invalid/foreign.git\n".as_slice(),
                ));
            }
            assert!(!args.contains(&"push".into()));
            Ok(git_response(command))
        });
        let error = Git::new(&runner)
            .commit_and_push(&fixture.repo, true)
            .unwrap_err();
        assert!(error.to_string().contains("Remote origin"));
        assert!(!error.to_string().contains("SECRET"));
    }
}

#[test]
fn backup_is_refused_outside_main() {
    let fixture = Fixture::new();
    let runner = FakeRunner(|command: &CommandSpec| {
        if args(command) == ["symbolic-ref", "--short", "HEAD"] {
            return Ok(CommandOutput::success(b"feature\n".as_slice()));
        }
        Ok(git_response(command))
    });
    assert!(
        Git::new(&runner)
            .commit_and_push(&fixture.repo, false)
            .unwrap_err()
            .to_string()
            .contains("on main")
    );
}

#[test]
fn missing_indexed_or_staged_transcripts_cannot_publish_deletions() {
    for indexed in [true, false] {
        let fixture = Fixture::new();
        if indexed {
            fixture.backup(&[transcript("ses_test")]);
            std::fs::remove_file(fixture.repo.root().join("sessions/ses_test.json")).unwrap();
        }
        let runner = FakeRunner(|command: &CommandSpec| {
            if args(command) == ["diff", "--cached", "--name-only", "-z"] {
                return Ok(CommandOutput::success(
                    b"sessions/ses_test.json\0".as_slice(),
                ));
            }
            assert!(!args(command).contains(&"add".into()));
            Ok(git_response(command))
        });
        assert!(
            Git::new(&runner)
                .commit_and_push(&fixture.repo, false)
                .unwrap_err()
                .to_string()
                .contains("no backup deletion")
        );
    }
}

#[test]
fn extension_transitions_stage_only_the_replaced_extension_and_new_file() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_test")]);
    fixture
        .repo
        .write_transcript_with_limits("ses_test", &transcript("ses_test"), 1, usize::MAX)
        .unwrap();
    fixture
        .repo
        .save_index(&fixture.repo.load_index().unwrap())
        .unwrap();
    let selected = RefCell::new(Vec::new());
    let runner = FakeRunner(|command: &CommandSpec| {
        let arguments = args(command);
        if arguments == ["ls-files", "-z"] {
            return Ok(CommandOutput::success(
                b"sessions/ses_test.json\0".as_slice(),
            ));
        }
        for arg in arguments {
            if let Some(path) = arg.strip_prefix("--pathspec-from-file=") {
                selected.borrow_mut().extend(
                    std::fs::read_to_string(path)
                        .unwrap()
                        .split('\0')
                        .map(str::to_owned),
                );
            }
        }
        Ok(git_response(command))
    });
    Git::new(&runner)
        .commit_and_push(&fixture.repo, false)
        .unwrap();
    assert!(selected.borrow().contains(&"sessions/ses_test.json".into()));
    assert!(
        selected
            .borrow()
            .contains(&"sessions/ses_test.json.gz".into())
    );
}

#[test]
fn unconfirmed_push_is_an_error_and_never_forces_history() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_test")]);
    let reads = Cell::new(0);
    let runner = FakeRunner(|command: &CommandSpec| {
        let arguments = args(command);
        assert!(!arguments.iter().any(|arg| arg.starts_with("--force")));
        if arguments.first().map(String::as_str) == Some("ls-remote") {
            reads.set(reads.get() + 1);
            return Ok(CommandOutput::success(if reads.get() == 1 {
                Vec::new()
            } else {
                b"other\trefs/heads/main\n".to_vec()
            }));
        }
        if arguments == ["rev-parse", "HEAD"] {
            return Ok(CommandOutput::success(b"local\n".as_slice()));
        }
        Ok(git_response(command))
    });
    let error = Git::new(&runner)
        .commit_and_push(&fixture.repo, true)
        .unwrap_err();
    assert!(error.to_string().contains("not confirmed"));
    assert_eq!(reads.get(), 2);
}

#[test]
fn local_only_commit_never_contacts_remote() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_test")]);
    let runner = FakeRunner(|command: &CommandSpec| {
        assert!(
            !args(command)
                .iter()
                .any(|arg| matches!(arg.as_str(), "push" | "ls-remote"))
        );
        Ok(git_response(command))
    });
    assert!(
        !Git::new(&runner)
            .commit_and_push(&fixture.repo, false)
            .unwrap()
            .pushed
    );
}

#[cfg(unix)]
struct LocalGit;

#[cfg(unix)]
impl CommandRunner for LocalGit {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput> {
        // URL checks are mocked; commits and pushes use a real local bare
        // repository, never the network.
        if args(spec).starts_with(&["remote".into(), "get-url".into()]) {
            return Ok(CommandOutput::success(TEST_REMOTE_URL.as_bytes()));
        }
        let output = std::process::Command::new(&spec.program)
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &spec.cwd)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_AUTHOR_NAME", "OpenCode tests")
            .env("GIT_COMMITTER_NAME", "OpenCode tests")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .stdin(std::process::Stdio::null())
            .output()?;
        Ok(CommandOutput {
            code: output.status.code(),
            stdout: output.stdout,
        })
    }
}

#[cfg(unix)]
fn local_command(repo: &Repository, args: &[&str]) -> Vec<u8> {
    crate::process::checked(
        &LocalGit,
        &CommandSpec::new("git", args.iter().copied(), repo.root()),
    )
    .unwrap()
    .stdout
}

#[cfg(unix)]
fn local_repo(fixture: &Fixture, remote: &Path) {
    local_command(&fixture.repo, &["init", "-b", "main"]);
    local_command(
        &fixture.repo,
        &["init", "--bare", "-b", "main", remote.to_str().unwrap()],
    );
    local_command(
        &fixture.repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    for name in [
        "README.md",
        ".gitattributes",
        "tests/unit/test with spaces.rs",
    ] {
        atomic_write(&fixture.repo.root().join(name), b"test\n").unwrap();
    }
    atomic_write(
        &fixture.repo.root().join(".gitignore"),
        b".state.json\n.lock\ntmp/\nlogs/\ntarget/\n",
    )
    .unwrap();
    fixture.backup(&[transcript("ses_test")]);
}

#[cfg(unix)]
#[test]
fn real_git_commit_push_and_retry_without_network() {
    let fixture = Fixture::new();
    let remote = tempfile::tempdir().unwrap();
    local_repo(&fixture, remote.path());
    fixture
        .repo
        .save_state(json!({"test": "must stay local"}))
        .unwrap();
    atomic_write(&fixture.repo.root().join("target/build-secret"), b"SECRET").unwrap();
    let git = Git::new(&LocalGit);
    assert_eq!(
        git.commit_and_push(&fixture.repo, true).unwrap(),
        GitReport {
            committed: true,
            pushed: true
        }
    );
    assert_eq!(
        git.commit_and_push(&fixture.repo, true).unwrap(),
        GitReport {
            committed: false,
            pushed: false
        }
    );
    let tracked = String::from_utf8(local_command(&fixture.repo, &["ls-files"])).unwrap();
    for name in [".state.json", ".lock", "target/build-secret"] {
        assert!(!tracked.lines().any(|line| line == name));
    }
    for name in [
        "sessions/ses_test.json",
        crate::CONFIG_FILE,
        ".gitattributes",
    ] {
        assert!(tracked.lines().any(|line| line == name));
    }
}

#[cfg(unix)]
#[test]
fn real_git_non_fast_forward_preserves_local_backup_and_remote_history() {
    let fixture = Fixture::new();
    let remote = tempfile::tempdir().unwrap();
    local_repo(&fixture, remote.path());
    let git = Git::new(&LocalGit);
    git.commit_and_push(&fixture.repo, true).unwrap();
    let peer = Fixture::new();
    let checkout = peer.repo.root().join("checkout");
    local_command(
        &peer.repo,
        &[
            "clone",
            remote.path().to_str().unwrap(),
            checkout.to_str().unwrap(),
        ],
    );
    let peer_repo = Repository::new(&checkout).unwrap();
    atomic_write(&checkout.join("README.md"), b"remote change\n").unwrap();
    local_command(&peer_repo, &["add", "README.md"]);
    local_command(&peer_repo, &["commit", "-m", "remote change"]);
    local_command(&peer_repo, &["push", "origin", "main"]);
    let remote_head = local_command(&peer_repo, &["rev-parse", "HEAD"]);
    let mut value = transcript("ses_test");
    value["info"]["time"]["updated"] = json!(124);
    assert!(
        fixture
            .repo
            .sync(
                &MockSource::new(vec![value.clone()]),
                &git,
                crate::SyncOptions::default()
            )
            .is_err()
    );
    assert_eq!(
        fixture
            .repo
            .read_transcript("sessions/ses_test.json")
            .unwrap(),
        value
    );
    assert_eq!(fixture.repo.load_state().unwrap()["phase"], "error");
    assert!(
        fixture
            .repo
            .load_state()
            .unwrap()
            .get("last_success_at")
            .is_none()
    );
    let actual_remote = local_command(
        &fixture.repo,
        &["ls-remote", "--heads", "origin", "refs/heads/main"],
    );
    assert_eq!(
        std::str::from_utf8(&actual_remote)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap(),
        std::str::from_utf8(&remote_head).unwrap().trim()
    );
}

#[cfg(unix)]
#[test]
fn real_git_never_stages_unrelated_files_in_a_backup_folder() {
    let fixture = Fixture::new();
    let remote = tempfile::tempdir().unwrap();
    local_repo(&fixture, remote.path());
    for name in ["notes.txt", "tests/test.rs", "credentials.env"] {
        atomic_write(
            &fixture.repo.root().join(name),
            b"synthetic unrelated data\n",
        )
        .unwrap();
    }
    Git::new(&LocalGit)
        .commit_and_push(&fixture.repo, false)
        .unwrap();
    let tracked = String::from_utf8(local_command(&fixture.repo, &["ls-files"])).unwrap();
    for name in ["notes.txt", "tests/test.rs", "credentials.env", "README.md"] {
        assert!(!tracked.lines().any(|line| line == name));
    }
    assert!(tracked.contains("sessions/ses_test.json"));
}
