use super::*;
use crate::OpenCode;
use std::collections::HashMap;

fn client<'a, R>(fixture: &'a Fixture, runner: &'a R) -> OpenCode<'a, R> {
    OpenCode {
        repo: &fixture.repo,
        runner,
        home: fixture.repo.root().join("home"),
        executable: Some(PathBuf::from("/fake/opencode")),
    }
}

fn query(command: &CommandSpec) -> HashMap<String, String> {
    let args = args(command);
    form_urlencoded::parse(args[2].split_once('?').unwrap().1.as_bytes())
        .into_owned()
        .collect()
}

#[test]
fn malformed_session_lists_are_rejected() {
    let fixture = Fixture::new();
    for page in [
        json!({}),
        json!({"data": [], "cursor": []}),
        json!({"data": ["invalid"], "cursor": {}}),
        json!({"data": [{"id": "../bad"}], "cursor": {}}),
    ] {
        let runner =
            FakeRunner(|_: &CommandSpec| Ok(CommandOutput::success(json_bytes(&page).unwrap())));
        assert!(client(&fixture, &runner).list_sessions().is_err());
    }
}

#[test]
fn archives_children_and_all_pages_are_listed_without_project_filters() {
    let fixture = Fixture::new();
    let calls = RefCell::new(Vec::new());
    let runner = FakeRunner(|command: &CommandSpec| {
        assert_eq!(command.cwd, fixture.repo.root().join("home"));
        let params = query(command);
        calls.borrow_mut().push(params.clone());
        let page = if params["archived"] == "true" {
            json!({"data": [transcript("ses_archive")["info"]], "cursor": {"next": null}})
        } else if params.contains_key("cursor") {
            json!({"data": [child("ses_child", "ses_test")["info"]], "cursor": {"next": null}})
        } else {
            json!({"data": [transcript("ses_test")["info"]], "cursor": {"next": "next"}})
        };
        Ok(CommandOutput::success(json_bytes(&page).unwrap()))
    });
    let values = client(&fixture, &runner).list_sessions().unwrap();
    assert_eq!(values.len(), 3);
    assert_eq!(values[0]["id"], "ses_test");
    assert_eq!(values[1]["parentID"], "ses_test");
    assert!(
        calls
            .borrow()
            .iter()
            .all(|params| !params.contains_key("parentID")
                && !params.contains_key("directory")
                && params["limit"] == "100"
                && params["order"] == "asc")
    );
}

#[test]
fn duplicated_sessions_are_deduplicated_without_reordering_first_page() {
    let fixture = Fixture::new();
    let runner = FakeRunner(|command: &CommandSpec| {
        let mut info = transcript("ses_test")["info"].clone();
        info["title"] = json!(query(command)["archived"].clone());
        Ok(CommandOutput::success(
            json_bytes(&json!({"data": [info], "cursor": {}})).unwrap(),
        ))
    });
    let values = client(&fixture, &runner).list_sessions().unwrap();
    assert_eq!(values.len(), 1);
    assert_eq!(values[0]["title"], "true");
}

#[test]
fn pagination_cycles_and_invalid_cursors_are_rejected() {
    let fixture = Fixture::new();
    for cursor in [json!("cycle"), json!(""), json!(123)] {
        let count = Cell::new(0);
        let runner = FakeRunner(|_: &CommandSpec| {
            count.set(count.get() + 1);
            assert!(count.get() <= 2);
            Ok(CommandOutput::success(
                json_bytes(&json!({"data": [], "cursor": {"next": cursor}})).unwrap(),
            ))
        });
        let error = client(&fixture, &runner).list_sessions().unwrap_err();
        assert!(error.to_string().contains("pagination"));
    }
}

#[test]
fn opaque_cursors_are_url_encoded() {
    let fixture = Fixture::new();
    let cursor = "opaque+/&?= cursor";
    let runner = FakeRunner(|command: &CommandSpec| {
        let params = query(command);
        let next = if params["archived"] == "false" && !params.contains_key("cursor") {
            json!(cursor)
        } else {
            if let Some(value) = params.get("cursor") {
                assert_eq!(value, cursor);
                assert!(args(command)[2].contains("%2B%2F%26%3F%3D+cursor"));
            }
            Value::Null
        };
        Ok(CommandOutput::success(
            json_bytes(&json!({"data": [], "cursor": {"next": next}})).unwrap(),
        ))
    });
    assert!(
        client(&fixture, &runner)
            .list_sessions()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn export_uses_unsanitized_v2_endpoint_and_validates_the_response() {
    let fixture = Fixture::new();
    let runner = FakeRunner(|command: &CommandSpec| {
        assert_eq!(
            args(command),
            [
                "api",
                "get",
                "/api/experimental/session/ses_test/export?sanitize=false"
            ]
        );
        Ok(CommandOutput::success(
            json_bytes(&json!({"data": transcript("ses_test")})).unwrap(),
        ))
    });
    assert_eq!(
        client(&fixture, &runner)
            .export_session("ses_test")
            .unwrap(),
        transcript("ses_test")
    );
    let wrong = FakeRunner(|_: &CommandSpec| {
        Ok(CommandOutput::success(
            json_bytes(&json!({"data": transcript("ses_other")})).unwrap(),
        ))
    });
    assert!(client(&fixture, &wrong).export_session("ses_test").is_err());
}

#[test]
fn invalid_ids_are_rejected_before_executing_opencode() {
    let fixture = Fixture::new();
    let runner =
        FakeRunner(|_: &CommandSpec| -> Result<CommandOutput> { panic!("must not call OpenCode") });
    assert!(
        client(&fixture, &runner)
            .export_session("../../SECRET")
            .is_err()
    );
}

#[test]
fn invalid_json_response_does_not_leak_raw_transcripts() {
    let fixture = Fixture::new();
    let runner =
        FakeRunner(|_: &CommandSpec| Ok(CommandOutput::success(b"SECRET not JSON".as_slice())));
    let error = client(&fixture, &runner).list_sessions().unwrap_err();
    assert!(!error.to_string().contains("SECRET"));
}

#[test]
fn import_paths_remain_individual_arguments() {
    let fixture = Fixture::new();
    let file = fixture.repo.root().join("session with spaces.json");
    let directory = fixture.repo.root().join("project ; $(SECRET)");
    let runner = FakeRunner(|command: &CommandSpec| {
        assert_eq!(command.cwd, fixture.repo.root());
        assert_eq!(command.args.len(), 5);
        assert_eq!(command.args[2], file.as_os_str());
        assert_eq!(command.args[4], directory.as_os_str());
        Ok(CommandOutput::success(Vec::new()))
    });
    client(&fixture, &runner)
        .import_session(&file, &directory)
        .unwrap();
}
