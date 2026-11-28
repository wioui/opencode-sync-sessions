use super::*;
use crate::storage::utc_now;
use crate::{AGENT_LABEL, DEFAULT_INTERVAL_SECONDS, LaunchAgent};
use plist::{Dictionary, Value as PlistValue};

fn agent<'a, R>(fixture: &'a Fixture, runner: &'a R) -> LaunchAgent<'a, R> {
    LaunchAgent {
        repo: &fixture.repo,
        runner,
        home: fixture.repo.root().join("home"),
        executable: fixture.repo.root().join("target/release/opencode-sync"),
        macos: true,
        uid: 501,
    }
}

fn write_plist(path: &Path, dictionary: Dictionary) {
    let mut bytes = Vec::new();
    PlistValue::Dictionary(dictionary)
        .to_writer_xml(&mut bytes)
        .unwrap();
    atomic_write(path, &bytes).unwrap();
}

#[test]
fn install_requires_a_successful_github_sync() {
    let fixture = Fixture::new();
    let runner =
        FakeRunner(|_: &CommandSpec| -> Result<CommandOutput> { panic!("must not run launchctl") });
    let error = agent(&fixture, &runner)
        .install(DEFAULT_INTERVAL_SECONDS)
        .unwrap_err();
    assert!(error.to_string().contains("first complete remote backup"));
}

#[test]
fn installed_agent_is_daily_and_uses_binary_repo_and_daily_guard() {
    let fixture = Fixture::new();
    fixture
        .repo
        .save_state(json!({"last_success_at": utc_now()}))
        .unwrap();
    let calls = RefCell::new(Vec::new());
    let runner = FakeRunner(|command: &CommandSpec| {
        calls.borrow_mut().push(args(command));
        Ok(CommandOutput::success(Vec::new()))
    });
    let agent = agent(&fixture, &runner);
    agent.install(DEFAULT_INTERVAL_SECONDS).unwrap();
    let job = PlistValue::from_file(agent.plist_path()).unwrap();
    let job = job.as_dictionary().unwrap();
    assert_eq!(job["StartInterval"].as_unsigned_integer(), Some(86400));
    assert_eq!(job["Umask"].as_unsigned_integer(), Some(0o077));
    assert_eq!(job["RunAtLoad"].as_boolean(), Some(true));
    let arguments = job["ProgramArguments"].as_array().unwrap();
    assert_eq!(arguments[0].as_string(), agent.executable.to_str());
    assert_eq!(arguments[1].as_string(), Some("--repo"));
    assert_eq!(arguments[2].as_string(), fixture.repo.root().to_str());
    assert_eq!(arguments[3].as_string(), Some("sync"));
    assert_eq!(arguments[4].as_string(), Some("--scheduled"));
    let environment = job["EnvironmentVariables"].as_dictionary().unwrap();
    let search_path = environment["PATH"].as_string().unwrap();
    assert!(std::env::split_paths(search_path).any(|path| path == agent.home.join(".cargo/bin")));
    assert!(
        std::env::split_paths(search_path).any(|path| path == agent.home.join(".opencode/bin"))
    );
    assert_eq!(calls.borrow()[0][0], "bootstrap");
}

#[test]
fn unknown_existing_agent_is_not_replaced_or_uninstalled() {
    let fixture = Fixture::new();
    fixture
        .repo
        .save_state(json!({"last_success_at": utc_now()}))
        .unwrap();
    let runner =
        FakeRunner(|_: &CommandSpec| -> Result<CommandOutput> { panic!("must not run launchctl") });
    let agent = agent(&fixture, &runner);
    let mut job = Dictionary::new();
    job.insert("Label".into(), PlistValue::String("unknown".into()));
    write_plist(&agent.plist_path(), job);
    let before = std::fs::read(agent.plist_path()).unwrap();
    assert!(agent.install(DEFAULT_INTERVAL_SECONDS).is_err());
    assert!(agent.uninstall().is_err());
    assert_eq!(std::fs::read(agent.plist_path()).unwrap(), before);
}

#[test]
fn reinstall_updates_only_the_known_job_for_this_backup_folder() {
    let fixture = Fixture::new();
    fixture
        .repo
        .save_state(json!({"last_success_at": utc_now()}))
        .unwrap();
    let calls = RefCell::new(Vec::new());
    let runner = FakeRunner(|command: &CommandSpec| {
        calls.borrow_mut().push(args(command));
        Ok(CommandOutput::success(Vec::new()))
    });
    let agent = agent(&fixture, &runner);
    agent.install(DEFAULT_INTERVAL_SECONDS).unwrap();
    calls.borrow_mut().clear();
    agent.install(DEFAULT_INTERVAL_SECONDS).unwrap();
    assert!(calls.borrow().iter().any(|args| args[0] == "bootout"));
    assert!(calls.borrow().iter().any(|args| args[0] == "bootstrap"));
}

#[test]
fn an_agent_for_another_repository_is_not_replaced() {
    let fixture = Fixture::new();
    fixture
        .repo
        .save_state(json!({"last_success_at": utc_now()}))
        .unwrap();
    let runner =
        FakeRunner(|_: &CommandSpec| -> Result<CommandOutput> { panic!("must not run launchctl") });
    let agent = agent(&fixture, &runner);
    let mut job = Dictionary::new();
    job.insert("Label".into(), PlistValue::String(AGENT_LABEL.into()));
    job.insert(
        "ProgramArguments".into(),
        PlistValue::Array(vec![
            PlistValue::String(agent.executable.to_string_lossy().into_owned()),
            PlistValue::String("--repo".into()),
            PlistValue::String("/other/repository".into()),
            PlistValue::String("sync".into()),
            PlistValue::String("--scheduled".into()),
        ]),
    );
    write_plist(&agent.plist_path(), job);
    assert!(agent.install(DEFAULT_INTERVAL_SECONDS).is_err());
}

#[test]
fn status_reports_disk_permission_failure_only_after_a_failed_run() {
    let fixture = Fixture::new();
    for exit_code in [2, 0] {
        let runner = FakeRunner(|_: &CommandSpec| {
            Ok(CommandOutput::success(
                format!("last exit code = {exit_code}\n").into_bytes(),
            ))
        });
        let agent = agent(&fixture, &runner);
        let mut job = Dictionary::new();
        job.insert(
            "StartInterval".into(),
            PlistValue::Integer(86400_u64.into()),
        );
        write_plist(&agent.plist_path(), job);
        atomic_write(
            &fixture.repo.log_dir().join("sync-error.log"),
            b"Old or current error: Operation not permitted\n",
        )
        .unwrap();
        let status = agent.status().unwrap();
        assert_eq!(status["installed"], true);
        assert_eq!(status["loaded"], true);
        assert_eq!(status["last_exit_code"], exit_code);
        if exit_code == 2 {
            assert_eq!(status["macos_disk_permission_required"], true);
        } else {
            assert!(status.get("macos_disk_permission_required").is_none());
        }
    }
}

#[test]
fn uninstall_removes_only_an_owned_agent() {
    let fixture = Fixture::new();
    fixture
        .repo
        .save_state(json!({"last_success_at": utc_now()}))
        .unwrap();
    let runner = FakeRunner(|_: &CommandSpec| Ok(CommandOutput::success(Vec::new())));
    let agent = agent(&fixture, &runner);
    agent.install(DEFAULT_INTERVAL_SECONDS).unwrap();
    assert_eq!(agent.uninstall().unwrap()["installed"], false);
    assert!(!agent.plist_path().exists());
    assert!(agent.uninstall().is_ok());
}

#[test]
fn non_macos_and_too_short_intervals_are_rejected() {
    let fixture = Fixture::new();
    fixture
        .repo
        .save_state(json!({"last_success_at": utc_now()}))
        .unwrap();
    let runner =
        FakeRunner(|_: &CommandSpec| -> Result<CommandOutput> { panic!("must not run launchctl") });
    let mut agent = agent(&fixture, &runner);
    assert!(agent.install(59).is_err());
    agent.macos = false;
    assert!(agent.install(DEFAULT_INTERVAL_SECONDS).is_err());
    assert_eq!(agent.status().unwrap()["installed"], false);
}

#[test]
fn xml_special_characters_in_paths_are_escaped() {
    let fixture = Fixture::new();
    fixture
        .repo
        .save_state(json!({"last_success_at": utc_now()}))
        .unwrap();
    let runner = FakeRunner(|_: &CommandSpec| Ok(CommandOutput::success(Vec::new())));
    let mut agent = agent(&fixture, &runner);
    agent.home = fixture.repo.root().join("home & <test>");
    agent.install(DEFAULT_INTERVAL_SECONDS).unwrap();
    let job = PlistValue::from_file(agent.plist_path()).unwrap();
    let environment = job.as_dictionary().unwrap()["EnvironmentVariables"]
        .as_dictionary()
        .unwrap();
    assert_eq!(environment["HOME"].as_string(), agent.home.to_str());
}
