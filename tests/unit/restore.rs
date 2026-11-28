use super::*;
use crate::restore::import_order;
use crate::{RestoreAllOptions, RestoreOptions};

fn options(fixture: &Fixture, apply: bool, children: bool) -> RestoreOptions {
    RestoreOptions {
        directory: fixture.repo.root().to_path_buf(),
        apply,
        children,
    }
}

#[test]
fn preview_includes_parents_before_children_without_importing() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_parent"), child("ses_child", "ses_parent")]);
    let source = MockSource::new(vec![]);
    let report = fixture
        .repo
        .restore(&source, "ses_child", options(&fixture, false, false))
        .unwrap();
    assert_eq!(report["preview"], true);
    assert_eq!(report["import_order"], json!(["ses_parent", "ses_child"]));
    assert!(source.imports.borrow().is_empty());
}

#[test]
fn apply_imports_descendants_and_removes_permissions_only_from_temporary_copies() {
    let fixture = Fixture::new();
    let mut parent = transcript("ses_parent");
    parent["info"]["permissions"] = json!([{"effect": "allow", "resource": "*"}]);
    parent["messages"][0]["permissions"] = json!("historical context");
    fixture.backup(&[
        parent.clone(),
        child("ses_child", "ses_parent"),
        child("ses_grandchild", "ses_child"),
    ]);
    let before = std::fs::read(fixture.repo.root().join("sessions/ses_parent.json")).unwrap();
    let source = MockSource::new(vec![]);
    let report = fixture
        .repo
        .restore(&source, "ses_parent", options(&fixture, true, true))
        .unwrap();
    assert_eq!(report["preview"], false);
    assert_eq!(
        report["imported"],
        json!(["ses_parent", "ses_child", "ses_grandchild"])
    );
    let imports = source.imports.borrow();
    assert_eq!(imports.len(), 3);
    assert!(imports[0].0["info"].get("permissions").is_none());
    assert_eq!(
        imports[0].0["messages"][0]["permissions"],
        "historical context"
    );
    assert_eq!(imports[0].1, fixture.repo.root());
    assert_eq!(
        std::fs::read(fixture.repo.root().join("sessions/ses_parent.json")).unwrap(),
        before
    );
    assert_eq!(
        fixture
            .repo
            .read_transcript("sessions/ses_parent.json")
            .unwrap(),
        parent
    );
    assert_eq!(
        std::fs::read_dir(fixture.repo.tmp_dir()).unwrap().count(),
        0
    );
}

#[test]
fn parent_cycles_and_missing_parents_are_rejected() {
    for values in [
        vec![child("ses_a", "ses_b"), child("ses_b", "ses_a")],
        vec![child("ses_a", "ses_missing")],
    ] {
        let fixture = Fixture::new();
        fixture.backup(&values);
        let source = MockSource::new(vec![]);
        assert!(
            fixture
                .repo
                .restore(&source, "ses_a", options(&fixture, true, true))
                .is_err()
        );
        assert!(source.imports.borrow().is_empty());
    }
}

#[test]
fn live_collisions_block_the_entire_restore() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_parent"), child("ses_child", "ses_parent")]);
    let mut archived = transcript("ses_parent");
    archived["info"]["time"]["archived"] = json!(100);
    let source = MockSource::new(vec![archived]);
    let error = fixture
        .repo
        .restore(&source, "ses_child", options(&fixture, true, false))
        .unwrap_err();
    assert!(error.to_string().contains("already present"));
    assert!(source.imports.borrow().is_empty());
}

#[test]
fn all_transcripts_are_validated_before_first_import() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_parent"), child("ses_child", "ses_parent")]);
    atomic_write(
        &fixture.repo.root().join("sessions/ses_child.json"),
        &json_bytes(&transcript("ses_other")).unwrap(),
    )
    .unwrap();
    let source = MockSource::new(vec![]);
    assert!(
        fixture
            .repo
            .restore(&source, "ses_child", options(&fixture, true, false))
            .is_err()
    );
    assert!(source.imports.borrow().is_empty());
}

#[test]
fn inconsistent_parent_metadata_is_rejected() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_parent"), child("ses_child", "ses_parent")]);
    let mut index = fixture.repo.load_index().unwrap();
    index["sessions"]["ses_child"]["parent_id"] = Value::Null;
    fixture.repo.save_index(&index).unwrap();
    let source = MockSource::new(vec![]);
    assert!(
        fixture
            .repo
            .restore(&source, "ses_child", options(&fixture, true, false))
            .is_err()
    );
    assert!(source.imports.borrow().is_empty());
}

#[test]
fn null_parent_id_is_compatible_with_existing_backups() {
    let fixture = Fixture::new();
    let mut value = transcript("ses_test");
    value["info"]["parentID"] = Value::Null;
    fixture.backup(&[value]);
    assert!(
        fixture
            .repo
            .restore(
                &MockSource::new(vec![]),
                "ses_test",
                options(&fixture, false, false)
            )
            .is_ok()
    );
}

#[test]
fn temporary_import_files_are_cleaned_after_failure() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_test")]);
    let source = MockSource {
        import_error: true,
        ..MockSource::new(vec![])
    };
    assert!(
        fixture
            .repo
            .restore(&source, "ses_test", options(&fixture, true, false))
            .is_err()
    );
    assert_eq!(
        std::fs::read_dir(fixture.repo.tmp_dir()).unwrap().count(),
        0
    );
}

#[test]
fn deeply_nested_parents_do_not_use_recursive_stack_frames() {
    let mut records = serde_json::Map::new();
    for position in 0..5000 {
        records.insert(format!("ses_{position}"), json!({"parent_id": if position == 0 { None } else { Some(format!("ses_{}", position - 1)) }}));
    }
    let order = import_order(&records, "ses_4999", false).unwrap();
    assert_eq!(order.len(), 5000);
    assert_eq!(order.first().unwrap(), "ses_0");
    assert_eq!(order.last().unwrap(), "ses_4999");
}

#[test]
fn invalid_restore_target_and_session_are_rejected() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_test")]);
    let source = MockSource::new(vec![]);
    assert!(
        fixture
            .repo
            .restore(&source, "../SECRET", options(&fixture, false, false))
            .is_err()
    );
    let mut missing = options(&fixture, false, false);
    missing.directory = fixture.repo.root().join("missing");
    assert!(fixture.repo.restore(&source, "ses_test", missing).is_err());
}

fn with_directory(mut value: Value, directory: &Path) -> Value {
    value["info"]["location"]["directory"] = json!(directory);
    value
}

#[test]
fn restore_all_preview_uses_original_directories_and_skips_existing_sessions() {
    let fixture = Fixture::new();
    let dir_a = fixture.repo.root().join("proj-a");
    let dir_b = fixture.repo.root().join("proj-b");
    std::fs::create_dir(&dir_a).unwrap();
    std::fs::create_dir(&dir_b).unwrap();

    let existing_session = transcript("ses_existing"); // /test inexistant, ignoré car déjà présent
    let parent_session = with_directory(transcript("ses_parent"), &dir_a);
    let child_session = with_directory(child("ses_child", "ses_parent"), &dir_a);
    let other_session = with_directory(transcript("ses_other"), &dir_b);
    fixture.backup(&[
        existing_session.clone(),
        child_session,
        parent_session,
        other_session,
    ]);

    let source = MockSource::new(vec![existing_session]);
    let report = fixture
        .repo
        .restore_all(&source, RestoreAllOptions::default())
        .unwrap();
    assert_eq!(report["all"], true);
    assert_eq!(report["preview"], true);
    assert_eq!(report["total_backed_up"], 4);
    assert_eq!(report["skipped_existing"], json!(["ses_existing"]));
    let order: Vec<_> = report["import_order"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap())
        .collect();
    assert_eq!(order.len(), 3);
    let parent_pos = order.iter().position(|id| *id == "ses_parent").unwrap();
    let child_pos = order.iter().position(|id| *id == "ses_child").unwrap();
    assert!(parent_pos < child_pos);
    assert_eq!(
        report["directories"]["ses_parent"],
        json!(dir_a.canonicalize().unwrap())
    );
    assert_eq!(
        report["directories"]["ses_other"],
        json!(dir_b.canonicalize().unwrap())
    );
    assert!(source.imports.borrow().is_empty());
}

#[test]
fn restore_all_apply_imports_in_order_and_strips_permissions_only_from_temp_copies() {
    let fixture = Fixture::new();
    let dir_a = fixture.repo.root().join("proj-a");
    let dir_b = fixture.repo.root().join("proj-b");
    std::fs::create_dir(&dir_a).unwrap();
    std::fs::create_dir(&dir_b).unwrap();

    let mut parent_session = with_directory(transcript("ses_parent"), &dir_a);
    parent_session["info"]["permissions"] = json!([{"effect": "allow", "resource": "*"}]);
    let child_session = with_directory(child("ses_child", "ses_parent"), &dir_a);
    let gz_session = with_directory(transcript("ses_gz"), &dir_b);
    fixture.backup(&[parent_session.clone(), child_session]);
    fixture
        .repo
        .write_transcript_with_limits("ses_gz", &gz_session, 1, usize::MAX)
        .unwrap();
    fixture
        .repo
        .save_index(&fixture.repo.load_index().unwrap())
        .unwrap();
    let parent_before =
        std::fs::read(fixture.repo.root().join("sessions/ses_parent.json")).unwrap();

    let source = MockSource::new(vec![]);
    let report = fixture
        .repo
        .restore_all(
            &source,
            RestoreAllOptions {
                apply: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(report["preview"], false);
    assert_eq!(report["errors"], json!([]));
    let imported: Vec<_> = report["imported"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap())
        .collect();
    assert_eq!(imported.len(), 3);
    assert!(
        imported.iter().position(|id| *id == "ses_parent").unwrap()
            < imported.iter().position(|id| *id == "ses_child").unwrap()
    );

    let imports = source.imports.borrow();
    assert_eq!(imports.len(), 3);
    let imported_parent = imports
        .iter()
        .find(|(value, _)| value["info"]["id"] == "ses_parent")
        .unwrap();
    assert!(imported_parent.0["info"].get("permissions").is_none());
    assert_eq!(imported_parent.1, dir_a.canonicalize().unwrap());
    let imported_gz = imports
        .iter()
        .find(|(value, _)| value["info"]["id"] == "ses_gz")
        .unwrap();
    assert_eq!(imported_gz.1, dir_b.canonicalize().unwrap());
    assert_eq!(
        std::fs::read(fixture.repo.root().join("sessions/ses_parent.json")).unwrap(),
        parent_before
    );
    assert_eq!(
        std::fs::read_dir(fixture.repo.tmp_dir()).unwrap().count(),
        0
    );
}

#[test]
fn restore_all_supports_fallback_directory_and_global_directory_override() {
    let fixture = Fixture::new();
    let existing_dir = fixture.repo.root().join("existing");
    let fallback_dir = fixture.repo.root().join("fallback");
    let override_dir = fixture.repo.root().join("override");
    for dir in [&existing_dir, &fallback_dir, &override_dir] {
        std::fs::create_dir(dir).unwrap();
    }

    let s_existing = with_directory(transcript("ses_existing_dir"), &existing_dir);
    let s_missing = transcript("ses_missing_dir"); // /test n'existe pas
    let mut s_null = transcript("ses_null_dir");
    s_null["info"]["location"]["directory"] = Value::Null;
    fixture.backup(&[s_existing, s_missing, s_null]);

    let source = MockSource::new(vec![]);
    // Sans --directory ni --fallback-directory : échec avant tout import.
    let error = fixture
        .repo
        .restore_all(
            &source,
            RestoreAllOptions {
                apply: true,
                ..Default::default()
            },
        )
        .unwrap_err();
    assert!(error.to_string().contains("--fallback-directory"));
    assert!(source.imports.borrow().is_empty());

    // Conflit entre --directory et --fallback-directory refusé.
    assert!(
        fixture
            .repo
            .restore_all(
                &source,
                RestoreAllOptions {
                    directory: Some(override_dir.clone()),
                    fallback_directory: Some(fallback_dir.clone()),
                    apply: false,
                },
            )
            .is_err()
    );

    // Avec --fallback-directory : les dossiers existants sont conservés, les absents basculent.
    let report = fixture
        .repo
        .restore_all(
            &source,
            RestoreAllOptions {
                fallback_directory: Some(fallback_dir.clone()),
                apply: false,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        report["directories"]["ses_existing_dir"],
        json!(existing_dir.canonicalize().unwrap())
    );
    assert_eq!(
        report["directories"]["ses_missing_dir"],
        json!(fallback_dir.canonicalize().unwrap())
    );
    assert_eq!(
        report["directories"]["ses_null_dir"],
        json!(fallback_dir.canonicalize().unwrap())
    );

    // Avec --directory : toutes les sessions vont dans le dossier cible.
    let report = fixture
        .repo
        .restore_all(
            &source,
            RestoreAllOptions {
                directory: Some(override_dir.clone()),
                apply: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(report["imported"].as_array().unwrap().len(), 3);
    let expected = override_dir.canonicalize().unwrap();
    assert!(
        source
            .imports
            .borrow()
            .iter()
            .all(|(_, directory)| *directory == expected)
    );
}

#[test]
fn restore_all_validates_all_transcripts_and_cycles_before_first_import() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_a"), transcript("ses_b")]);
    atomic_write(
        &fixture.repo.root().join("sessions/ses_b.json"),
        &json_bytes(&transcript("ses_other")).unwrap(),
    )
    .unwrap();
    let source = MockSource::new(vec![]);
    assert!(
        fixture
            .repo
            .restore_all(
                &source,
                RestoreAllOptions {
                    directory: Some(fixture.repo.root().to_path_buf()),
                    apply: true,
                    ..Default::default()
                },
            )
            .is_err()
    );
    assert!(source.imports.borrow().is_empty());

    let cycle = Fixture::new();
    cycle.backup(&[child("ses_a", "ses_b"), child("ses_b", "ses_a")]);
    assert!(
        cycle
            .repo
            .restore_all(
                &source,
                RestoreAllOptions {
                    directory: Some(cycle.repo.root().to_path_buf()),
                    apply: true,
                    ..Default::default()
                },
            )
            .is_err()
    );
    assert!(source.imports.borrow().is_empty());
}

#[test]
fn restore_all_handles_empty_backup_and_all_existing_cleanly() {
    let fixture = Fixture::new();
    let source = MockSource::new(vec![]);
    let empty = fixture
        .repo
        .restore_all(
            &source,
            RestoreAllOptions {
                apply: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(empty["total_backed_up"], 0);
    assert_eq!(empty["import_order"], json!([]));
    assert_eq!(empty["imported"], json!([]));
    assert_eq!(empty["errors"], json!([]));

    let existing = transcript("ses_done");
    fixture.backup(std::slice::from_ref(&existing));
    let source = MockSource::new(vec![existing]);
    let all_skipped = fixture
        .repo
        .restore_all(
            &source,
            RestoreAllOptions {
                apply: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(all_skipped["import_order"], json!([]));
    assert_eq!(all_skipped["skipped_existing"], json!(["ses_done"]));
    assert_eq!(all_skipped["imported"], json!([]));
    assert_eq!(all_skipped["errors"], json!([]));
    assert!(source.imports.borrow().is_empty());
}

#[test]
fn restore_all_skips_children_of_failed_parent_and_cleans_tmp() {
    let fixture = Fixture::new();
    fixture.backup(&[
        transcript("ses_parent"),
        child("ses_child", "ses_parent"),
        transcript("ses_independent"),
    ]);
    let mut source = MockSource::new(vec![]);
    source.importer = Some(Box::new(|value, _| {
        if value["info"]["id"] == "ses_parent" {
            return Err(SyncError::new("Import parent échoué."));
        }
        Ok(())
    }));
    let report = fixture
        .repo
        .restore_all(
            &source,
            RestoreAllOptions {
                directory: Some(fixture.repo.root().to_path_buf()),
                apply: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(report["imported"], json!(["ses_independent"]));
    let errors: Vec<_> = report["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry.as_str().unwrap())
        .collect();
    assert_eq!(errors.len(), 2);
    assert!(errors.iter().any(|entry| entry.starts_with("ses_parent:")));
    assert!(errors.iter().any(|entry| entry.starts_with("ses_child:")));
    assert_eq!(source.imports.borrow().len(), 1);
    assert_eq!(
        source.imports.borrow()[0].0["info"]["id"],
        "ses_independent"
    );
    assert_eq!(
        std::fs::read_dir(fixture.repo.tmp_dir()).unwrap().count(),
        0
    );
}

#[test]
fn restore_rejects_valid_json_with_a_mismatched_checksum() {
    let fixture = Fixture::new();
    fixture.backup(&[transcript("ses_test")]);
    let mut changed = transcript("ses_test");
    changed["messages"][0]["text"] = json!("Synthetic altered content");
    atomic_write(
        &fixture.repo.root().join("sessions/ses_test.json"),
        &json_bytes(&changed).unwrap(),
    )
    .unwrap();
    let source = MockSource::new(vec![]);
    let error = fixture
        .repo
        .restore(&source, "ses_test", options(&fixture, true, false))
        .unwrap_err();
    assert!(error.to_string().contains("checksum mismatch"));
    assert!(source.imports.borrow().is_empty());
}
