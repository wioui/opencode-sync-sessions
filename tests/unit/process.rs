use super::*;
use crate::ProcessRunner;
use crate::process::checked;

#[cfg(unix)]
#[test]
fn timeout_is_sanitized_and_does_not_leak_arguments() {
    let fixture = Fixture::new();
    let runner = ProcessRunner::new(fixture.repo.tmp_dir());
    let mut command = CommandSpec::new("/bin/sleep", ["2"], fixture.repo.root());
    command.timeout = std::time::Duration::from_millis(20);
    let error = runner.run(&command).unwrap_err();
    assert!(error.to_string().contains("Timeout"));
    assert!(!error.to_string().contains("2"));
}

#[cfg(unix)]
#[test]
fn command_errors_do_not_include_stdout_stderr_or_argument_secrets() {
    let fixture = Fixture::new();
    let runner = ProcessRunner::new(fixture.repo.tmp_dir());
    let command = CommandSpec::new(
        "/bin/sh",
        ["-c", "printf SECRET; printf SECRET >&2; exit 1"],
        fixture.repo.root(),
    );
    let error = checked(&runner, &command).unwrap_err();
    assert!(!error.to_string().contains("SECRET"));
    assert!(error.to_string().contains("code 1"));
}

#[test]
fn unrecognized_command_actions_are_not_logged() {
    let fixture = Fixture::new();
    let runner = FakeRunner(|_: &CommandSpec| {
        Ok(CommandOutput {
            code: Some(2),
            stdout: b"SECRET".to_vec(),
        })
    });
    let error = checked(
        &runner,
        &CommandSpec::new("git", ["SECRET"], fixture.repo.root()),
    )
    .unwrap_err();
    assert!(!error.to_string().contains("SECRET"));
}

#[cfg(unix)]
#[test]
fn file_backed_output_is_not_truncated_above_256_kib() {
    let fixture = Fixture::new();
    let runner = ProcessRunner::new(fixture.repo.tmp_dir());
    let output = checked(
        &runner,
        &CommandSpec::new(
            "/bin/sh",
            ["-c", "dd if=/dev/zero bs=1048576 count=1"],
            fixture.repo.root(),
        ),
    )
    .unwrap();
    assert_eq!(output.stdout.len(), 1024 * 1024);
    assert!(output.stdout.iter().all(|byte| *byte == 0));
}

#[cfg(unix)]
#[test]
fn child_has_no_stdin_and_git_cannot_prompt() {
    let fixture = Fixture::new();
    let runner = ProcessRunner::new(fixture.repo.tmp_dir());
    let output = checked(
        &runner,
        &CommandSpec::new(
            "/bin/sh",
            [
                "-c",
                "printf '%s' \"$GIT_TERMINAL_PROMPT\"; if read value; then exit 1; fi",
            ],
            fixture.repo.root(),
        ),
    )
    .unwrap();
    assert_eq!(output.stdout, b"0");
}

#[cfg(unix)]
#[test]
fn shell_metacharacters_in_arguments_are_not_executed() {
    let fixture = Fixture::new();
    let runner = ProcessRunner::new(fixture.repo.tmp_dir());
    let marker = fixture.repo.root().join("must-not-exist");
    let attack = format!("hello;$(touch {})", marker.display());
    let output = checked(
        &runner,
        &CommandSpec::new(
            "/bin/sh",
            ["-c", "printf '%s' \"$1\"", "test", &attack],
            fixture.repo.root(),
        ),
    )
    .unwrap();
    assert_eq!(output.stdout, attack.as_bytes());
    assert!(!marker.exists());
}

#[test]
fn missing_program_error_is_sanitized() {
    let fixture = Fixture::new();
    let runner = ProcessRunner::new(fixture.repo.tmp_dir());
    let error = runner
        .run(&CommandSpec::new(
            fixture.repo.root().join("missing-program"),
            ["SECRET"],
            fixture.repo.root(),
        ))
        .unwrap_err();
    assert!(!error.to_string().contains("SECRET"));
    assert!(error.to_string().contains("Cannot start"));
}
