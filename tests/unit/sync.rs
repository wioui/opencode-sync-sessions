use super::*;
use crate::SyncOptions;
use crate::storage::utc_now;

#[test]
fn resume_skips_already_exported_sessions() {
    let fixture = Fixture::new();
    fixture
        .repo
        .write_transcript("ses_test", &transcript("ses_test"))
        .unwrap();
    let source = MockSource::new(vec![transcript("ses_test"), transcript("ses_second")]);
    let result = fixture
        .repo
        .sync(&source, &MockGit::default(), SyncOptions::default())
        .unwrap();
    assert_eq!(result["exported"], 1);
    assert_eq!(result["total_backed_up"], 2);
    assert_eq!(*source.exports.borrow(), ["ses_second"]);
}

#[test]
fn index_and_progress_are_checkpointed_before_next_export() {
    let fixture = Fixture::new();
    let mut source = MockSource::new(vec![transcript("ses_test"), transcript("ses_second")]);
    source.exporter = Some(Box::new(|sid| {
        if sid == "ses_second" {
            assert!(
                read_json(&fixture.repo.index_path()).unwrap()["sessions"]
                    .get("ses_test")
                    .is_some()
            );
            assert_eq!(
                fixture.repo.load_state().unwrap()["progress"]["processed"],
                1
            );
            return Err(SyncError::new("Export échoué."));
        }
        Ok(transcript(sid))
    }));
    let report = fixture
        .repo
        .sync(&source, &MockGit::default(), SyncOptions::default())
        .unwrap();
    assert_eq!(report["errors"].as_array().unwrap().len(), 1);
    let state = fixture.repo.load_state().unwrap();
    assert!(state.get("last_success_at").is_none());
    assert_eq!(state["phase"], "partial");
}

#[test]
fn push_failure_preserves_completed_exports_and_progress() {
    let fixture = Fixture::new();
    let git = MockGit {
        fail: true,
        ..Default::default()
    };
    assert!(
        fixture
            .repo
            .sync(
                &MockSource::new(vec![transcript("ses_test")]),
                &git,
                SyncOptions::default()
            )
            .is_err()
    );
    assert!(
        fixture.repo.load_index().unwrap()["sessions"]
            .get("ses_test")
            .is_some()
    );
    let state = fixture.repo.load_state().unwrap();
    assert_eq!(state["progress"]["processed"], 1);
    assert_eq!(state["phase"], "error");
    assert!(state.get("last_success_at").is_none());
}

#[test]
fn local_only_is_not_reported_as_cloud_success() {
    let fixture = Fixture::new();
    let report = fixture
        .repo
        .sync(
            &MockSource::new(vec![transcript("ses_test")]),
            &MockGit::default(),
            SyncOptions {
                push: false,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(report["pushed"], false);
    let state = fixture.repo.load_state().unwrap();
    assert!(state.get("last_success_at").is_none());
    assert!(state.get("last_local_success_at").is_some());
}

#[test]
fn scheduled_run_skips_if_sync_already_succeeded_today() {
    let fixture = Fixture::new();
    fixture
        .repo
        .save_state(json!({"last_success_at": utc_now()}))
        .unwrap();
    let source = MockSource {
        list_error: true,
        ..MockSource::new(vec![])
    };
    let git = MockGit::default();
    assert_eq!(
        fixture
            .repo
            .sync(
                &source,
                &git,
                SyncOptions {
                    scheduled: true,
                    ..Default::default()
                }
            )
            .unwrap()["skipped"],
        true
    );
    assert_eq!(git.calls.get(), 0);
    assert!(
        fixture
            .repo
            .load_state()
            .unwrap()
            .get("last_attempt_at")
            .is_none()
    );
}

#[test]
fn manual_command_can_sync_again_same_day() {
    let fixture = Fixture::new();
    fixture
        .repo
        .save_state(json!({"last_success_at": utc_now()}))
        .unwrap();
    let report = fixture
        .repo
        .sync(
            &MockSource::new(vec![transcript("ses_test")]),
            &MockGit::default(),
            SyncOptions::default(),
        )
        .unwrap();
    assert_eq!(report["exported"], 1);
}

#[test]
fn deleted_session_remains_in_backup() {
    let fixture = Fixture::new();
    fixture
        .repo
        .sync(
            &MockSource::new(vec![transcript("ses_test")]),
            &MockGit::default(),
            SyncOptions::default(),
        )
        .unwrap();
    fixture
        .repo
        .sync(
            &MockSource::new(vec![]),
            &MockGit::default(),
            SyncOptions::default(),
        )
        .unwrap();
    let index = fixture.repo.load_index().unwrap();
    let record = &index["sessions"]["ses_test"];
    assert_eq!(record["present_locally"], false);
    assert!(
        fixture
            .repo
            .root()
            .join(record["file"].as_str().unwrap())
            .is_file()
    );
}

#[test]
fn concurrent_sync_is_refused() {
    let fixture = Fixture::new();
    let _lock = fixture.repo.lock().unwrap();
    let error = fixture
        .repo
        .sync(
            &MockSource::new(vec![]),
            &MockGit::default(),
            SyncOptions::default(),
        )
        .unwrap_err();
    assert!(error.to_string().contains("already running"));
}

#[test]
fn force_reexports_unchanged_sessions_and_missing_files_are_reexported() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_test")]);
    let source = MockSource::new(vec![transcript("ses_test")]);
    let git = MockGit::default();
    assert_eq!(
        fixture
            .repo
            .sync(
                &source,
                &git,
                SyncOptions {
                    force: true,
                    ..Default::default()
                }
            )
            .unwrap()["exported"],
        1
    );
    std::fs::remove_file(fixture.repo.root().join("sessions/ses_test.json")).unwrap();
    assert_eq!(
        fixture
            .repo
            .sync(&source, &git, SyncOptions::default())
            .unwrap()["exported"],
        1
    );
}

#[test]
fn changed_metadata_triggers_export() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_test")]);
    let mut value = transcript("ses_test");
    value["info"]["title"] = json!("Nouveau titre");
    let report = fixture
        .repo
        .sync(
            &MockSource::new(vec![value]),
            &MockGit::default(),
            SyncOptions::default(),
        )
        .unwrap();
    assert_eq!(report["exported"], 1);
    assert_eq!(
        fixture.repo.load_index().unwrap()["sessions"]["ses_test"]["title"],
        "Nouveau titre"
    );
}

#[test]
fn partial_or_failed_runs_do_not_advance_previous_cloud_success() {
    let fixture = Fixture::new();
    let previous = "2000-01-01T00:00:00Z";
    fixture
        .repo
        .save_state(json!({"last_success_at": previous}))
        .unwrap();
    let mut source = MockSource::new(vec![transcript("ses_test")]);
    source.exporter = Some(Box::new(|_| Err(SyncError::new("Export échoué."))));
    fixture
        .repo
        .sync(&source, &MockGit::default(), SyncOptions::default())
        .unwrap();
    assert_eq!(
        fixture.repo.load_state().unwrap()["last_success_at"],
        previous
    );
    source.exporter = None;
    let git = MockGit {
        fail: true,
        ..Default::default()
    };
    assert!(
        fixture
            .repo
            .sync(&source, &git, SyncOptions::default())
            .is_err()
    );
    assert_eq!(
        fixture.repo.load_state().unwrap()["last_success_at"],
        previous
    );
}

#[test]
fn remote_already_up_to_date_still_counts_as_confirmed_cloud_success() {
    let fixture = Fixture::new();
    let git = MockGit {
        pushed: false,
        ..Default::default()
    };
    let report = fixture
        .repo
        .sync(
            &MockSource::new(vec![transcript("ses_test")]),
            &git,
            SyncOptions::default(),
        )
        .unwrap();
    assert_eq!(report["pushed"], false);
    assert!(
        fixture
            .repo
            .load_state()
            .unwrap()
            .get("last_success_at")
            .is_some()
    );
}

#[test]
fn malformed_list_never_replaces_existing_index() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_saved")]);
    let before = std::fs::read(fixture.repo.index_path()).unwrap();
    let source = MockSource {
        list_error: true,
        ..MockSource::new(vec![])
    };
    assert!(
        fixture
            .repo
            .sync(&source, &MockGit::default(), SyncOptions::default())
            .is_err()
    );
    assert_eq!(std::fs::read(fixture.repo.index_path()).unwrap(), before);
}

#[test]
fn scheduled_backups_compare_utc_dates_even_with_non_utc_timestamps() {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    let now = OffsetDateTime::parse("2026-11-28T00:30:00Z", &Rfc3339).unwrap();
    assert!(crate::sync::same_utc_day("2026-11-27T20:00:00-05:00", now).unwrap());
    assert!(!crate::sync::same_utc_day("2026-11-28T01:00:00+02:00", now).unwrap());
    assert!(crate::sync::same_utc_day("invalid timestamp", now).is_err());
}
