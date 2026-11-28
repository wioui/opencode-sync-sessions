use super::*;

#[cfg(unix)]
#[test]
fn lock_uses_exclusive_nonblocking_flock() {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;

    let fixture = Fixture::new();
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(fixture.repo.root().join(".lock"))
        .unwrap();
    // SAFETY: the descriptor belongs to a live File; flock takes no pointers.
    assert_eq!(
        unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    assert!(
        fixture
            .repo
            .lock()
            .err()
            .unwrap()
            .to_string()
            .contains("already running")
    );
    drop(file);
    assert!(fixture.repo.lock().is_ok());
}

#[test]
fn malformed_export_metadata_never_replaces_a_valid_backup() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_test")]);
    let before = std::fs::read(fixture.repo.root().join("sessions/ses_test.json")).unwrap();
    let mut invalid = transcript("ses_test");
    invalid["info"]["location"] = json!("invalid location object");
    let source = MockSource::new(vec![invalid]);
    let report = fixture
        .repo
        .sync(
            &source,
            &MockGit::default(),
            crate::SyncOptions {
                force: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(report["exported"], 0);
    assert_eq!(report["errors"].as_array().unwrap().len(), 1);
    assert_eq!(
        std::fs::read(fixture.repo.root().join("sessions/ses_test.json")).unwrap(),
        before
    );
    assert!(
        fixture
            .repo
            .load_state()
            .unwrap()
            .get("last_success_at")
            .is_none()
    );
}
