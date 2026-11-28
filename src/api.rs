use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::process::checked;
use crate::storage::{info_id, valid_session_id, validate_transcript};
use crate::{CommandRunner, CommandSpec, Repository, Result, SyncError};

pub trait SessionSource {
    fn list_sessions(&self) -> Result<Vec<Value>>;
    fn export_session(&self, sid: &str) -> Result<Value>;
    fn import_session(&self, file: &Path, directory: &Path) -> Result<()>;
}

pub struct OpenCode<'a, R> {
    pub(crate) repo: &'a Repository,
    pub(crate) runner: &'a R,
    pub(crate) home: PathBuf,
    pub(crate) executable: Option<PathBuf>,
}

impl<'a, R: CommandRunner> OpenCode<'a, R> {
    pub fn new(repo: &'a Repository, runner: &'a R) -> Result<Self> {
        let home = dirs::home_dir().ok_or_else(|| SyncError::new("Home directory not found."))?;
        Ok(Self {
            repo,
            runner,
            home,
            executable: None,
        })
    }

    fn executable(&self) -> Result<PathBuf> {
        self.executable.clone().map_or_else(find_opencode, Ok)
    }

    fn api(&self, path: &str, params: &[(&str, &str)]) -> Result<Value> {
        let mut path = path.to_owned();
        if !params.is_empty() {
            let query = form_urlencoded::Serializer::new(String::new())
                .extend_pairs(params.iter().copied())
                .finish();
            path.push('?');
            path.push_str(&query);
        }
        let output = checked(
            self.runner,
            &CommandSpec::new(
                self.executable()?.as_os_str(),
                ["api", "get", &path],
                &self.home,
            ),
        )?;
        serde_json::from_slice(&output.stdout)
            .map_err(|_| SyncError::new("Invalid JSON response from OpenCode."))
    }
}

impl<R: CommandRunner> SessionSource for OpenCode<'_, R> {
    fn list_sessions(&self) -> Result<Vec<Value>> {
        let mut sessions = Vec::new();
        let mut positions = HashMap::new();
        for archived in ["false", "true"] {
            let mut cursor = None;
            let mut seen = HashSet::new();
            loop {
                let mut params = vec![("limit", "100"), ("order", "asc"), ("archived", archived)];
                if let Some(cursor) = cursor.as_deref() {
                    params.push(("cursor", cursor));
                }
                let page = self.api("/api/session", &params)?;
                let Some(data) = page.get("data").and_then(Value::as_array) else {
                    return Err(SyncError::new(
                        "Invalid OpenCode session list; the index has not been replaced.",
                    ));
                };
                let Some(cursors) = page.get("cursor").and_then(Value::as_object) else {
                    return Err(SyncError::new(
                        "Invalid OpenCode session list; the index has not been replaced.",
                    ));
                };
                for item in data {
                    if !item.is_object() {
                        return Err(SyncError::new("Invalid OpenCode session metadata."));
                    }
                    let sid = info_id(item)?.to_owned();
                    if let Some(position) = positions.get(&sid) {
                        sessions[*position] = item.clone();
                    } else {
                        positions.insert(sid, sessions.len());
                        sessions.push(item.clone());
                    }
                }
                match cursors.get("next") {
                    None | Some(Value::Null) => break,
                    Some(Value::String(next)) if !next.is_empty() && seen.insert(next.clone()) => {
                        cursor = Some(next.clone());
                    }
                    _ => return Err(SyncError::new("Circular OpenCode pagination.")),
                }
            }
        }
        Ok(sessions)
    }

    fn export_session(&self, sid: &str) -> Result<Value> {
        valid_session_id(sid)?;
        let response = self.api(
            &format!("/api/experimental/session/{sid}/export"),
            &[("sanitize", "false")],
        )?;
        let transcript = response.get("data").unwrap_or(&Value::Null);
        validate_transcript(transcript, sid)?;
        Ok(transcript.clone())
    }

    fn import_session(&self, file: &Path, directory: &Path) -> Result<()> {
        let args: Vec<OsString> = vec![
            "session".into(),
            "import".into(),
            file.as_os_str().to_owned(),
            "--directory".into(),
            directory.as_os_str().to_owned(),
        ];
        checked(
            self.runner,
            &CommandSpec::new(self.executable()?.as_os_str(), args, self.repo.root()),
        )?;
        Ok(())
    }
}

fn find_opencode() -> Result<PathBuf> {
    let mut candidates: Vec<_> = std::env::var_os("PATH")
        .map(|path| {
            std::env::split_paths(&path)
                .map(|directory| directory.join("opencode"))
                .collect()
        })
        .unwrap_or_default();
    candidates.extend([
        PathBuf::from("/opt/homebrew/bin/opencode"),
        PathBuf::from("/usr/local/bin/opencode"),
    ]);
    candidates
        .into_iter()
        .find(|candidate| {
            if !candidate.is_file() {
                return false;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                candidate
                    .metadata()
                    .is_ok_and(|metadata| metadata.permissions().mode() & 0o111 != 0)
            }
            #[cfg(not(unix))]
            {
                true
            }
        })
        .ok_or_else(|| SyncError::new("Executable 'opencode' not found; check PATH."))
}
