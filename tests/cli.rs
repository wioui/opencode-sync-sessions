#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Mutex, MutexGuard};

use serde_json::{Value, json};
use tempfile::TempDir;

// Forked children can briefly inherit another thread's writable executable FD
// before exec closes it, causing ETXTBSY on Linux. Serialize fixture lifetimes
// so copying/writing executables cannot overlap another fixture's child launch.
static EXECUTABLE_FIXTURES: Mutex<()> = Mutex::new(());

struct Fixture {
    directory: TempDir,
    _execution_guard: MutexGuard<'static, ()>,
}

impl Fixture {
    fn new() -> Self {
        let execution_guard = EXECUTABLE_FIXTURES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fixture = Self {
            directory: tempfile::Builder::new()
                .prefix("opencode-sync-cli-")
                .tempdir()
                .unwrap(),
            _execution_guard: execution_guard,
        };
        fs::create_dir(fixture.root().join("home")).unwrap();
        fixture
    }

    fn root(&self) -> &Path {
        self.directory.path()
    }

    fn write(&self, name: &str, bytes: &[u8]) {
        let path = self.root().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn json(&self, name: &str, value: Value) {
        self.write(name, &serde_json::to_vec(&value).unwrap());
    }

    fn command(&self) -> Command {
        let mut command = isolated_command(Path::new(env!("CARGO_BIN_EXE_opencode-sync")), self);
        command.arg("--repo").arg(self.root());
        command
    }

    fn backup(&self) {
        self.json("sessions/ses_demo.json", transcript());
        self.json("index.json", json!({"format": "opencode-git-sync", "version": 1, "sessions": {
            "ses_demo": {"file": "sessions/ses_demo.json", "title": "Contexte Rust", "directory": "/project",
                "parent_id": null, "updated": 123, "present_locally": true},
        }}));
    }

    fn initialize_local(&self) {
        let report = success(
            self.command()
                .args(["init", "--local-only"])
                .output()
                .unwrap(),
        );
        assert_eq!(report["local_only"], true);
    }

    fn fake_opencode(&self, command: &mut Command) {
        self.write(
            "bin/opencode",
            br#"#!/bin/sh
printf '%s\n' "$3" >> "$FAKE_MARKER"
case "$1:$2" in
  api:get)
    case "$3" in
      /api/session\?*archived=true*) printf '{"data":[],"cursor":{"next":null}}\n' ;;
      /api/session\?*) cat "$FAKE_LIST" ;;
      /api/experimental/session/ses_demo/export\?*) cat "$FAKE_EXPORT" ;;
      *) exit 64 ;;
    esac ;;
  session:import)
    if [ -n "$FAKE_FAIL_IMPORT" ] && case "$3" in *"$FAKE_FAIL_IMPORT"*) true ;; *) false ;; esac; then
      exit 1
    fi
    cp "$3" "$FAKE_IMPORT"
    if [ -n "$FAKE_IMPORT_LOG" ]; then
      printf '%s|%s\n' "$(basename "$3")" "$5" >> "$FAKE_IMPORT_LOG"
    fi
    ;;
  *) exit 64 ;;
esac
"#,
        );
        fs::set_permissions(
            self.root().join("bin/opencode"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        command
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root().join("bin").display()),
            )
            .env("FAKE_MARKER", self.root().join("api-calls.log"))
            .env("FAKE_LIST", self.root().join("api-list.json"))
            .env("FAKE_EXPORT", self.root().join("api-export.json"))
            .env("FAKE_IMPORT", self.root().join("imported.json"));
    }
}

fn isolated_command(binary: &Path, fixture: &Fixture) -> Command {
    let mut command = Command::new(binary);
    command
        .current_dir(fixture.root())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", fixture.root().join("home"))
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "OpenCode tests")
        .env("GIT_COMMITTER_NAME", "OpenCode tests")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid");
    command
}

fn transcript() -> Value {
    json!({"info": {"id": "ses_demo", "title": "Contexte Rust", "projectID": "project-test",
        "location": {"directory": "/project"}, "time": {"created": 100, "updated": 123},
        "permissions": [{"effect": "allow"}]}, "messages": [{"type": "user", "text": "Données synthétiques"}]})
}

fn success(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn help_exposes_all_original_commands_and_repo_override() {
    let fixture = Fixture::new();
    let output = fixture.command().arg("--help").output().unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    for command in [
        "init",
        "sync",
        "status",
        "list",
        "restore",
        "install-agent",
        "uninstall-agent",
        "--repo",
    ] {
        assert!(help.contains(command));
    }
}

#[test]
fn list_and_status_read_existing_backup_without_changing_transcripts_or_index() {
    let fixture = Fixture::new();
    fixture.backup();
    let before = fs::read(fixture.root().join("sessions/ses_demo.json")).unwrap();
    let index_before = fs::read(fixture.root().join("index.json")).unwrap();
    let list = success(
        fixture
            .command()
            .args(["list", "--search", "rUsT"])
            .output()
            .unwrap(),
    );
    assert_eq!(list["count"], 1);
    let status = success(fixture.command().arg("status").output().unwrap());
    assert_eq!(status["total_backed_up"], 1);
    assert_eq!(status["launch_agent_installed"], false);
    assert_eq!(
        fs::read(fixture.root().join("sessions/ses_demo.json")).unwrap(),
        before
    );
    assert_eq!(
        fs::read(fixture.root().join("index.json")).unwrap(),
        index_before
    );
}

#[test]
fn invalid_index_returns_sanitized_json_error_without_overwriting_it() {
    let fixture = Fixture::new();
    fixture.write("index.json", b"SECRET not JSON");
    let output = fixture.command().arg("status").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert!(error["error"].is_string());
    assert!(!String::from_utf8(output.stderr).unwrap().contains("SECRET"));
    assert_eq!(
        fs::read(fixture.root().join("index.json")).unwrap(),
        b"SECRET not JSON"
    );
}

#[test]
fn scheduled_skip_never_calls_opencode_or_initializes_git() {
    let fixture = Fixture::new();
    fixture.json(
        ".state.json",
        json!({"last_success_at": time::OffsetDateTime::now_utc().format(&time::format_description::well_known::Rfc3339).unwrap()}),
    );
    let mut command = fixture.command();
    fixture.fake_opencode(&mut command);
    let report = success(command.args(["sync", "--scheduled"]).output().unwrap());
    assert_eq!(report["skipped"], true);
    assert!(!fixture.root().join("api-calls.log").exists());
    assert!(!fixture.root().join(".git").exists());
}

#[test]
fn native_cli_sync_is_incremental_and_local_only_does_not_claim_cloud_success() {
    let fixture = Fixture::new();
    fixture.write("README.md", b"Synthetic fixture\n");
    fixture.write(".gitignore", b".state.json\n.lock\nlogs/\ntmp/\ntarget/\n");
    fixture.json(
        "api-list.json",
        json!({"data": [transcript()["info"]], "cursor": {"next": null}}),
    );
    fixture.json("api-export.json", json!({"data": transcript()}));
    fixture.initialize_local();
    for expected in [1, 0] {
        let mut command = fixture.command();
        fixture.fake_opencode(&mut command);
        let report = success(command.args(["sync", "--no-push"]).output().unwrap());
        assert_eq!(report["exported"], expected);
        assert_eq!(report["pushed"], false);
        assert_eq!(report["total_backed_up"], 1);
    }
    let state: Value =
        serde_json::from_slice(&fs::read(fixture.root().join(".state.json")).unwrap()).unwrap();
    assert!(state.get("last_success_at").is_none());
    assert!(state.get("last_local_success_at").is_some());
    let output = Command::new("git")
        .args(["ls-files"])
        .current_dir(fixture.root())
        .output()
        .unwrap();
    assert!(output.status.success());
    let tracked = String::from_utf8(output.stdout).unwrap();
    assert!(tracked.lines().any(|line| line == "sessions/ses_demo.json"));
    assert!(
        !tracked.lines().any(|line| line == ".state.json"
            || line == "api-export.json"
            || line == "api-calls.log")
    );
}

#[test]
fn partial_cli_sync_returns_nonzero_and_preserves_progress() {
    let fixture = Fixture::new();
    fixture.write("README.md", b"Synthetic fixture\n");
    fixture.json(
        "api-list.json",
        json!({"data": [transcript()["info"]], "cursor": {"next": null}}),
    );
    fixture.json(
        "api-export.json",
        json!({"data": {"info": {"id": "ses_other"}, "messages": []}}),
    );
    fixture.initialize_local();
    let mut command = fixture.command();
    fixture.fake_opencode(&mut command);
    let output = command.args(["sync", "--no-push"]).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["errors"].as_array().unwrap().len(), 1);
    let state: Value =
        serde_json::from_slice(&fs::read(fixture.root().join(".state.json")).unwrap()).unwrap();
    assert_eq!(state["phase"], "partial");
    assert_eq!(state["progress"]["processed"], 1);
    assert!(state.get("last_success_at").is_none());
    assert!(!fixture.root().join("sessions/ses_demo.json").exists());
}

#[test]
fn cli_restore_is_preview_by_default_and_apply_uses_only_a_sanitized_copy() {
    let fixture = Fixture::new();
    fixture.backup();
    fixture.json(
        "api-list.json",
        json!({"data": [], "cursor": {"next": null}}),
    );
    let before = fs::read(fixture.root().join("sessions/ses_demo.json")).unwrap();
    for apply in [false, true] {
        let mut command = fixture.command();
        fixture.fake_opencode(&mut command);
        command
            .args(["restore", "ses_demo", "--directory"])
            .arg(fixture.root());
        if apply {
            command.arg("--apply");
        }
        let report = success(command.output().unwrap());
        assert_eq!(report["preview"], !apply);
        assert_eq!(fixture.root().join("imported.json").exists(), apply);
    }
    let imported: Value =
        serde_json::from_slice(&fs::read(fixture.root().join("imported.json")).unwrap()).unwrap();
    assert!(imported["info"].get("permissions").is_none());
    assert_eq!(
        fs::read(fixture.root().join("sessions/ses_demo.json")).unwrap(),
        before
    );
}

#[test]
fn repo_can_be_selected_by_environment_or_after_the_subcommand() {
    let fixture = Fixture::new();
    fixture.backup();
    let mut by_environment =
        isolated_command(Path::new(env!("CARGO_BIN_EXE_opencode-sync")), &fixture);
    by_environment.env("OPENCODE_SYNC_REPO", fixture.root());
    assert_eq!(
        success(by_environment.arg("list").output().unwrap())["count"],
        1
    );
    let mut by_flag = isolated_command(Path::new(env!("CARGO_BIN_EXE_opencode-sync")), &fixture);
    assert_eq!(
        success(
            by_flag
                .args(["list", "--repo"])
                .arg(fixture.root())
                .output()
                .unwrap()
        )["count"],
        1
    );
}

#[test]
fn moved_binary_detects_backup_near_it_without_a_compile_time_repo_path() {
    let fixture = Fixture::new();
    fixture.backup();
    fs::create_dir(fixture.root().join("bin")).unwrap();
    let binary = fixture.root().join("bin/opencode-sync");
    fs::copy(env!("CARGO_BIN_EXE_opencode-sync"), &binary).unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let mut command = isolated_command(&binary, &fixture);
    command.current_dir(elsewhere.path());
    let report = success(command.arg("status").output().unwrap());
    assert_eq!(
        report["repo"].as_str().unwrap(),
        fixture.root().canonicalize().unwrap().to_str().unwrap()
    );
    assert_eq!(report["total_backed_up"], 1);
}

#[test]
fn installed_binary_refuses_unrelated_directories_instead_of_initializing_them() {
    let fixture = Fixture::new();
    fixture.write("Cargo.toml", b"[package]\nname = \"unrelated-project\"\n");
    let installation = tempfile::tempdir().unwrap();
    let binary = installation.path().join("opencode-sync");
    fs::copy(env!("CARGO_BIN_EXE_opencode-sync"), &binary).unwrap();
    let output = isolated_command(&binary, &fixture)
        .arg("status")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert!(error["error"].as_str().unwrap().contains("--repo"));
    assert!(!fixture.root().join(".git").exists());
}

#[test]
fn cli_restore_all_is_preview_by_default_and_apply_imports_missing_sessions() {
    let fixture = Fixture::new();
    let project_a = fixture.root().join("project-a");
    let fallback = fixture.root().join("fallback");
    fs::create_dir(&project_a).unwrap();
    fs::create_dir(&fallback).unwrap();

    let mut parent = transcript();
    parent["info"]["id"] = json!("ses_parent");
    parent["info"]["location"]["directory"] = json!(&project_a);
    let mut child = transcript();
    child["info"]["id"] = json!("ses_child");
    child["info"]["parentID"] = json!("ses_parent");
    child["info"]["location"]["directory"] = json!("/missing/project");
    let mut existing = transcript();
    existing["info"]["id"] = json!("ses_existing");

    fixture.json("sessions/ses_parent.json", parent);
    fixture.json("sessions/ses_child.json", child);
    fixture.json("sessions/ses_existing.json", existing.clone());
    fixture.json(
        "index.json",
        json!({
            "format": "opencode-git-sync",
            "version": 1,
            "sessions": {
                "ses_parent": {"file": "sessions/ses_parent.json", "title": "Parent", "directory": project_a,
                    "parent_id": null, "updated": 100, "present_locally": true},
                "ses_child": {"file": "sessions/ses_child.json", "title": "Child", "directory": "/missing/project",
                    "parent_id": "ses_parent", "updated": 101, "present_locally": true},
                "ses_existing": {"file": "sessions/ses_existing.json", "title": "Existing", "directory": "/missing/other",
                    "parent_id": null, "updated": 102, "present_locally": true},
            }
        }),
    );
    fixture.json(
        "api-list.json",
        json!({"data": [existing["info"]], "cursor": {"next": null}}),
    );

    let import_log = fixture.root().join("imports.log");
    for apply in [false, true] {
        let mut command = fixture.command();
        fixture.fake_opencode(&mut command);
        command
            .env("FAKE_IMPORT_LOG", &import_log)
            .args(["restore", "--all", "--fallback-directory"])
            .arg(&fallback);
        if apply {
            command.arg("--apply");
        }
        let report = success(command.output().unwrap());
        assert_eq!(report["all"], true);
        assert_eq!(report["preview"], !apply);
        assert_eq!(report["import_order"], json!(["ses_parent", "ses_child"]));
        assert_eq!(report["skipped_existing"], json!(["ses_existing"]));
        assert_eq!(import_log.exists(), apply);
        if apply {
            assert_eq!(report["imported"], json!(["ses_parent", "ses_child"]));
            assert_eq!(report["errors"], json!([]));
        }
    }

    let lines: Vec<_> = fs::read_to_string(&import_log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(
        lines,
        vec![
            format!(
                "ses_parent.json|{}",
                project_a.canonicalize().unwrap().display()
            ),
            format!(
                "ses_child.json|{}",
                fallback.canonicalize().unwrap().display()
            ),
        ]
    );
}

#[test]
fn cli_restore_all_partial_failure_returns_nonzero_with_json_report() {
    let fixture = Fixture::new();
    let mut parent = transcript();
    parent["info"]["id"] = json!("ses_parent");
    let mut child = transcript();
    child["info"]["id"] = json!("ses_child");
    child["info"]["parentID"] = json!("ses_parent");
    let mut other = transcript();
    other["info"]["id"] = json!("ses_other");

    fixture.json("sessions/ses_parent.json", parent);
    fixture.json("sessions/ses_child.json", child);
    fixture.json("sessions/ses_other.json", other);
    fixture.json(
        "index.json",
        json!({
            "format": "opencode-git-sync",
            "version": 1,
            "sessions": {
                "ses_parent": {"file": "sessions/ses_parent.json", "title": "Parent", "directory": "/missing",
                    "parent_id": null, "updated": 100, "present_locally": true},
                "ses_child": {"file": "sessions/ses_child.json", "title": "Child", "directory": "/missing",
                    "parent_id": "ses_parent", "updated": 101, "present_locally": true},
                "ses_other": {"file": "sessions/ses_other.json", "title": "Other", "directory": "/missing",
                    "parent_id": null, "updated": 102, "present_locally": true},
            }
        }),
    );
    fixture.json(
        "api-list.json",
        json!({"data": [], "cursor": {"next": null}}),
    );

    let mut command = fixture.command();
    fixture.fake_opencode(&mut command);
    command
        .env("FAKE_FAIL_IMPORT", "ses_parent.json")
        .args(["restore", "--all", "--directory"])
        .arg(fixture.root())
        .arg("--apply");
    let output = command.output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["imported"], json!(["ses_other"]));
    assert_eq!(report["errors"].as_array().unwrap().len(), 2);
}

#[test]
fn cli_restore_rejects_missing_or_conflicting_arguments() {
    let fixture = Fixture::new();
    let dir = fixture.root().to_str().unwrap();
    for args in [
        vec!["restore"],
        vec!["restore", "--all", "ses_demo"],
        vec!["restore", "--all", "--children"],
        vec![
            "restore",
            "--all",
            "--directory",
            dir,
            "--fallback-directory",
            dir,
        ],
        vec!["restore", "ses_demo", "--fallback-directory", dir],
    ] {
        let output = fixture.command().args(&args).output().unwrap();
        assert!(!output.status.success(), "args should fail: {args:?}");
    }
}

#[test]
fn cli_init_accepts_a_custom_remote_but_never_exports_or_contacts_it() {
    let fixture = Fixture::new();
    let remote = "git@github.com:example/private-session-backup.git";
    let report = success(
        fixture
            .command()
            .args(["init", "--remote", remote, "--private"])
            .output()
            .unwrap(),
    );
    assert_eq!(report["initialized"], true);
    let config: Value =
        serde_json::from_slice(&fs::read(fixture.root().join("opencode-sync.json")).unwrap())
            .unwrap();
    assert_eq!(config["remote"], remote);
    assert_eq!(config["private_backup_acknowledged"], true);
    assert!(!fixture.root().join("sessions").exists());
    assert!(!fixture.root().join(".state.json").exists());
}

#[test]
fn cli_init_rejects_public_upstream_and_missing_privacy_acknowledgement() {
    let fixture = Fixture::new();
    for args in [
        vec![
            "init",
            "--remote",
            "https://github.com/example/private-backup.git",
        ],
        vec![
            "init",
            "--remote",
            "https://github.com/wioui/opencode-sync-sessions.git",
            "--private",
        ],
        vec![
            "init",
            "--local-only",
            "--remote",
            "https://github.com/example/private-backup.git",
            "--private",
        ],
    ] {
        assert!(
            !fixture
                .command()
                .args(args)
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    assert!(!fixture.root().join(".git").exists());
    assert!(!fixture.root().join("opencode-sync.json").exists());
}

#[test]
fn cli_sync_refuses_unconfigured_or_source_folders_before_calling_opencode() {
    let fixture = Fixture::new();
    for source_checkout in [false, true] {
        if source_checkout {
            fixture.write("Cargo.toml", b"[package]\nname = \"opencode-sync\"\n");
        }
        let mut command = fixture.command();
        fixture.fake_opencode(&mut command);
        let output = command.args(["sync", "--no-push"]).output().unwrap();
        assert!(!output.status.success());
        assert!(!fixture.root().join("api-calls.log").exists());
        assert!(!fixture.root().join("sessions").exists());
        assert!(!fixture.root().join(".state.json").exists());
    }
}

#[test]
fn shipped_synthetic_example_lists_and_restores_without_changing_backups() {
    let fixture = Fixture::new();
    let parent = include_bytes!("../examples/backup/sessions/ses_example.json");
    let child = include_bytes!("../examples/backup/sessions/ses_example_child.json");
    fixture.write(
        "index.json",
        include_bytes!("../examples/backup/index.json"),
    );
    fixture.write("sessions/ses_example.json", parent);
    fixture.write("sessions/ses_example_child.json", child);
    fixture.json(
        "api-list.json",
        json!({"data": [], "cursor": {"next": null}}),
    );
    let report = success(
        fixture
            .command()
            .args(["list", "--search", "Synthetic"])
            .output()
            .unwrap(),
    );
    assert_eq!(report["count"], 2);
    for apply in [false, true] {
        let mut command = fixture.command();
        fixture.fake_opencode(&mut command);
        command
            .args(["restore", "--all", "--directory"])
            .arg(fixture.root());
        if apply {
            command.arg("--apply");
        }
        let report = success(command.output().unwrap());
        assert_eq!(
            report["import_order"],
            json!(["ses_example", "ses_example_child"])
        );
        assert_eq!(report["preview"], !apply);
        if apply {
            assert_eq!(
                report["imported"],
                json!(["ses_example", "ses_example_child"])
            );
            assert_eq!(report["errors"], json!([]));
        }
    }
    assert_eq!(
        fs::read(fixture.root().join("sessions/ses_example.json")).unwrap(),
        parent
    );
    assert_eq!(
        fs::read(fixture.root().join("sessions/ses_example_child.json")).unwrap(),
        child
    );
    assert_eq!(fs::read_dir(fixture.root().join("tmp")).unwrap().count(), 0);
}

#[test]
fn cli_init_creates_a_missing_backup_folder_selected_by_environment() {
    let fixture = Fixture::new();
    let backup = fixture.root().join("new-backup");
    let mut command = isolated_command(Path::new(env!("CARGO_BIN_EXE_opencode-sync")), &fixture);
    command.env("OPENCODE_SYNC_REPO", &backup);
    let report = success(command.args(["init", "--local-only"]).output().unwrap());
    assert_eq!(report["repo"], json!(backup.canonicalize().unwrap()));
    assert!(backup.join("opencode-sync.json").is_file());
    assert!(backup.join("index.json").is_file());
    assert!(backup.join(".git").is_dir());
    assert!(!backup.join("sessions").exists());
}
