use super::*;
use crate::storage::{session_file_id, valid_session_id};

#[test]
fn recovers_existing_export_without_overwriting_it() {
    let fixture = Fixture::new();
    let value = transcript("ses_test");
    let stored = fixture.repo.write_transcript("ses_test", &value).unwrap();
    let before = std::fs::read(fixture.repo.root().join(&stored.file)).unwrap();
    let index = fixture.repo.load_index().unwrap();
    assert_eq!(index["sessions"]["ses_test"]["sha256"], stored.sha256);
    assert_eq!(
        std::fs::read(fixture.repo.root().join(&stored.file)).unwrap(),
        before
    );
    assert!(!fixture.repo.index_path().exists());
    assert!(
        !fixture
            .repo
            .needs_export(&value["info"], Some(&index["sessions"]["ses_test"]))
            .unwrap()
    );
}

#[test]
fn recovers_gzip_export() {
    let fixture = Fixture::new();
    let stored = fixture
        .repo
        .write_transcript_with_limits("ses_test", &transcript("ses_test"), 1, usize::MAX)
        .unwrap();
    assert!(stored.file.ends_with(".json.gz"));
    assert_eq!(
        fixture.repo.load_index().unwrap()["sessions"]["ses_test"]["file"],
        stored.file
    );
}

#[test]
fn incompatible_index_is_not_silently_reset() {
    let fixture = Fixture::new();
    let original = b"{\"sessions\": {}}";
    atomic_write(&fixture.repo.index_path(), original).unwrap();
    assert!(fixture.repo.load_index().is_err());
    assert_eq!(std::fs::read(fixture.repo.index_path()).unwrap(), original);
}

#[test]
fn wrong_session_id_in_existing_file_is_rejected() {
    let fixture = Fixture::new();
    atomic_write(
        &fixture.repo.root().join("sessions/ses_test.json"),
        &json_bytes(&transcript("ses_other")).unwrap(),
    )
    .unwrap();
    assert!(fixture.repo.load_index().is_err());
}

#[test]
fn non_finite_json_is_rejected() {
    for raw in [
        b"{\"bad\":NaN}".as_slice(),
        b"{\"bad\":Infinity}",
        b"{\"bad\":-Infinity}",
    ] {
        assert!(serde_json::from_slice::<Value>(raw).is_err());
    }
    assert!(serde_json::Number::from_f64(f64::NAN).is_none());
}

#[test]
fn github_size_limit_is_checked_after_compression_without_replacing_backup() {
    let fixture = Fixture::new();
    let stored = fixture
        .repo
        .write_transcript("ses_test", &transcript("ses_test"))
        .unwrap();
    let before = std::fs::read(fixture.repo.root().join(stored.file)).unwrap();
    let error = fixture
        .repo
        .write_transcript_with_limits("ses_test", &transcript("ses_test"), 1, 1)
        .err()
        .unwrap();
    assert!(error.to_string().contains("100 MiB"));
    assert!(
        !fixture
            .repo
            .root()
            .join("sessions/ses_test.json.gz")
            .exists()
    );
    assert_eq!(
        std::fs::read(fixture.repo.root().join("sessions/ses_test.json")).unwrap(),
        before
    );
}

#[test]
fn json_serialization_uses_canonical_utf8_format() {
    let value = json!({"z": [], "a": {"é": "Bonjour\n"}, "b": true});
    let expected =
        "{\n  \"a\": {\n    \"é\": \"Bonjour\\n\"\n  },\n  \"b\": true,\n  \"z\": []\n}\n";
    assert_eq!(json_bytes(&value).unwrap(), expected.as_bytes());
}

#[test]
fn unknown_fields_and_arbitrary_precision_numbers_are_lossless() {
    let fixture = Fixture::new();
    let value: Value = serde_json::from_str(r#"{"info":{"id":"ses_test","large":1234567890123456789012345678901234567890,"decimal":1.2345678901234567890123456789},"messages":[{"future":{"nested":["é",true,null]}}]}"#).unwrap();
    let stored = fixture.repo.write_transcript("ses_test", &value).unwrap();
    let raw = std::fs::read_to_string(fixture.repo.root().join(&stored.file)).unwrap();
    assert!(raw.contains("1234567890123456789012345678901234567890"));
    assert!(raw.contains("1.2345678901234567890123456789"));
    assert_eq!(fixture.repo.read_transcript(&stored.file).unwrap(), value);
}

#[test]
fn compression_is_deterministic_and_transitions_remove_only_the_old_extension() {
    let fixture = Fixture::new();
    let value = transcript("ses_test");
    let size = json_bytes(&value).unwrap().len();
    let stored = fixture
        .repo
        .write_transcript_with_limits("ses_test", &value, size, usize::MAX)
        .unwrap();
    let first = std::fs::read(fixture.repo.root().join(&stored.file)).unwrap();
    fixture
        .repo
        .write_transcript_with_limits("ses_test", &value, size, usize::MAX)
        .unwrap();
    assert_eq!(
        std::fs::read(fixture.repo.root().join(&stored.file)).unwrap(),
        first
    );
    assert_eq!(&first[4..8], &[0, 0, 0, 0]);
    assert_eq!(fixture.repo.read_transcript(&stored.file).unwrap(), value);
    let plain = fixture
        .repo
        .write_transcript_with_limits("ses_test", &value, size + 1, usize::MAX)
        .unwrap();
    assert!(plain.file.ends_with(".json"));
    assert!(!fixture.repo.root().join(stored.file).exists());
}

#[test]
fn recovers_interrupted_extension_transition() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_test")]);
    fixture
        .repo
        .write_transcript_with_limits("ses_test", &transcript("ses_test"), 1, usize::MAX)
        .unwrap();
    let index = fixture.repo.load_index().unwrap();
    assert_eq!(
        index["sessions"]["ses_test"]["file"],
        "sessions/ses_test.json.gz"
    );
    // La récupération ne réécrit pas l'index avant la prochaine sync.
    assert_eq!(
        read_json(&fixture.repo.index_path()).unwrap()["sessions"]["ses_test"]["file"],
        "sessions/ses_test.json"
    );
}

#[test]
fn invalid_transcript_never_replaces_a_session() {
    let fixture = Fixture::new();
    for value in [
        transcript("ses_other"),
        json!({"info": {"id": "ses_test"}, "messages": ["not an object"]}),
        json!({"info": {"id": "ses_test"}, "messages": [], "extra": true}),
    ] {
        assert!(fixture.repo.write_transcript("ses_test", &value).is_err());
    }
    assert!(!fixture.repo.root().join("sessions/ses_test.json").exists());
}

#[test]
fn session_identifiers_and_paths_reject_traversal_and_invalid_suffixes() {
    let fixture = Fixture::new();
    for sid in [
        "ses_",
        "../ses_test",
        "ses_../secret",
        "ses_é",
        "ses_test\n",
    ] {
        assert!(valid_session_id(sid).is_err());
    }
    assert!(valid_session_id(&format!("ses_{}", "a".repeat(200))).is_ok());
    assert!(valid_session_id(&format!("ses_{}", "a".repeat(201))).is_err());
    for path in [
        "../.state.json",
        "sessions/../ses_test.json",
        "sessions/ses_test.json.gz.extra",
        "/sessions/ses_test.json",
    ] {
        assert!(fixture.repo.session_path(path).is_err());
    }
    assert_eq!(
        session_file_id("sessions/ses_valid-123.json.gz"),
        Some("ses_valid-123")
    );
}

#[cfg(unix)]
#[test]
fn symlinks_and_broken_symlinks_cannot_escape_sessions() {
    let fixture = Fixture::new();
    std::fs::create_dir(fixture.repo.sessions_dir()).unwrap();
    let outside = fixture.repo.root().join("outside.json");
    atomic_write(&outside, b"{}").unwrap();
    std::os::unix::fs::symlink(&outside, fixture.repo.root().join("sessions/ses_test.json"))
        .unwrap();
    std::os::unix::fs::symlink(
        fixture.repo.root().join("missing.json"),
        fixture.repo.root().join("sessions/ses_broken.json"),
    )
    .unwrap();
    for sid in ["ses_test", "ses_broken"] {
        assert!(
            fixture
                .repo
                .session_path(&format!("sessions/{sid}.json"))
                .is_err()
        );
        assert!(
            fixture
                .repo
                .write_transcript(sid, &transcript(sid))
                .is_err()
        );
    }
    assert_eq!(std::fs::read(outside).unwrap(), b"{}");
}

#[cfg(unix)]
#[test]
fn atomic_files_are_private_and_failed_writes_leave_no_temporary_file() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = Fixture::new();
    fixture
        .repo
        .write_transcript("ses_test", &transcript("ses_test"))
        .unwrap();
    let path = fixture.repo.root().join("sessions/ses_test.json");
    assert_eq!(
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let directory = fixture.repo.root().join("cannot-replace-directory");
    std::fs::create_dir(&directory).unwrap();
    assert!(atomic_write(&directory, b"test").is_err());
    assert!(
        !std::fs::read_dir(fixture.repo.root())
            .unwrap()
            .any(|entry| entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".writing-"))
    );
}

#[test]
fn state_and_index_unknown_fields_are_preserved() {
    let fixture = Fixture::new();
    fixture
        .repo
        .save_state(json!({"custom": {"keep": true}}))
        .unwrap();
    assert_eq!(
        fixture.repo.save_state(json!({"phase": "done"})).unwrap()["custom"]["keep"],
        true
    );
    let mut index = fixture.repo.load_index().unwrap();
    index["custom"] = json!({"keep": true});
    fixture.repo.save_index(&index).unwrap();
    assert_eq!(fixture.repo.load_index().unwrap()["custom"]["keep"], true);
}

#[test]
fn list_filters_case_insensitively_and_sorts_by_updated() {
    let fixture = Fixture::new();
    let mut older = transcript("ses_older");
    older["info"]["title"] = json!("Recherche RUST");
    older["info"]["time"]["updated"] = json!(1);
    let mut newer = transcript("ses_newer");
    newer["info"]["location"]["directory"] = json!("/projet/rust");
    fixture.backup(&[older, newer]);
    let result = fixture.repo.list(Some("rUsT")).unwrap();
    assert_eq!(result["count"], 2);
    assert_eq!(result["sessions"][0]["id"], "ses_newer");
    assert_eq!(fixture.repo.list(Some("ses_older")).unwrap()["count"], 1);
    assert_eq!(fixture.repo.list(Some("absent")).unwrap()["count"], 0);
}

#[test]
fn timestamps_keep_the_existing_utc_seconds_format() {
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};
    let timestamp = OffsetDateTime::parse("2026-11-28T15:30:45.987654321+02:00", &Rfc3339).unwrap();
    assert_eq!(
        crate::storage::format_timestamp(timestamp).unwrap(),
        "2026-11-28T13:30:45Z"
    );
    let now = crate::storage::utc_now();
    assert!(OffsetDateTime::parse(&now, &Rfc3339).is_ok());
    assert!(now.ends_with('Z'));
    assert!(!now.contains('.'));
}
