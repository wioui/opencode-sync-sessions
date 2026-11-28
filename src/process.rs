use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use wait_timeout::ChildExt;

use crate::{Result, SyncError};

#[derive(Clone, Debug)]
pub struct CommandSpec {
    pub program: OsString,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    pub timeout: Duration,
}

impl CommandSpec {
    pub fn new<I, S>(program: impl Into<OsString>, args: I, cwd: impl Into<PathBuf>) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
            cwd: cwd.into(),
            timeout: Duration::from_secs(300),
        }
    }

    pub fn timeout(mut self, seconds: u64) -> Self {
        self.timeout = Duration::from_secs(seconds);
        self
    }

    fn program_name(&self) -> String {
        Path::new(&self.program)
            .file_name()
            .unwrap_or(&self.program)
            .to_string_lossy()
            .into_owned()
    }
}

#[derive(Clone, Debug)]
pub struct CommandOutput {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
}

impl CommandOutput {
    pub fn success(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            code: Some(0),
            stdout: stdout.into(),
        }
    }
}

pub trait CommandRunner {
    fn run(&self, command: &CommandSpec) -> Result<CommandOutput>;
}

pub struct ProcessRunner {
    tmp_dir: PathBuf,
}

impl ProcessRunner {
    pub fn new(tmp_dir: impl Into<PathBuf>) -> Self {
        Self {
            tmp_dir: tmp_dir.into(),
        }
    }

    fn output_file(&self) -> Result<File> {
        std::fs::create_dir_all(&self.tmp_dir)?;
        Ok(tempfile::tempfile_in(&self.tmp_dir)?)
    }
}

impl CommandRunner for ProcessRunner {
    fn run(&self, spec: &CommandSpec) -> Result<CommandOutput> {
        // Capture to files, not pipes: some OpenCode versions truncate large
        // exports when writing to a pipe.
        let mut stdout = self.output_file()?;
        let stderr = self.output_file()?;
        let mut child = Command::new(&spec.program)
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr)
            .spawn()
            .map_err(|_| {
                SyncError::new(format!(
                    "Cannot start {}; check the executable and permissions.",
                    spec.program_name()
                ))
            })?;

        let status = match child.wait_timeout(spec.timeout) {
            Ok(Some(status)) => status,
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SyncError::new(format!(
                    "Timeout running {}. Local progress has been preserved.",
                    spec.program_name()
                )));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        };

        stdout.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        stdout.read_to_end(&mut bytes)?;
        Ok(CommandOutput {
            code: status.code(),
            stdout: bytes,
        })
    }
}

pub(crate) fn checked(runner: &impl CommandRunner, spec: &CommandSpec) -> Result<CommandOutput> {
    let output = runner.run(spec)?;
    if output.code != Some(0) {
        // Never expose raw output or arbitrary arguments: they may contain
        // transcripts, secrets, or authenticated URLs.
        let action = spec
            .args
            .first()
            .and_then(|arg| arg.to_str())
            .filter(|arg| {
                matches!(
                    *arg,
                    "api"
                        | "session"
                        | "init"
                        | "remote"
                        | "symbolic-ref"
                        | "diff"
                        | "ls-files"
                        | "commit"
                        | "ls-remote"
                        | "rev-parse"
                        | "push"
                        | "bootstrap"
                        | "bootout"
                )
            })
            .unwrap_or("command");
        let code = output
            .code
            .map(|code| code.to_string())
            .unwrap_or_else(|| "signal".into());
        return Err(SyncError::new(format!(
            "{} {action} failed (code {code}). Local progress has been preserved.",
            spec.program_name()
        )));
    }
    Ok(output)
}
