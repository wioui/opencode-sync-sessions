use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use flate2::{Compression, GzBuilder, read::MultiGzDecoder};
use fs2::FileExt;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use time::{OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use crate::{Result, SyncError};

pub(crate) const GZIP_THRESHOLD_BYTES: usize = 45 * 1024 * 1024;
pub(crate) const GITHUB_MAX_FILE_BYTES: usize = 100 * 1024 * 1024;

pub struct Repository {
    root: PathBuf,
}

pub struct StoredTranscript {
    pub file: String,
    pub sha256: String,
    pub bytes: usize,
}

pub(crate) struct RepoLock {
    _file: File,
}

pub(crate) fn utc_now() -> String {
    format_timestamp(OffsetDateTime::now_utc()).expect("system clock is in the RFC 3339 range")
}

pub(crate) fn format_timestamp(timestamp: OffsetDateTime) -> Result<String> {
    timestamp
        .to_offset(UtcOffset::UTC)
        .replace_nanosecond(0)
        .expect("zero nanoseconds is valid")
        .format(&Rfc3339)
        .map_err(|_| SyncError::new("Timestamp cannot be represented as RFC 3339."))
}

pub(crate) fn json_bytes(value: &Value) -> Result<Vec<u8>> {
    // Canonical JSON: sorted keys, UTF-8, two-space indentation and newline.
    // arbitrary_precision preserves large numbers in message payloads.
    let mut bytes = serde_json::to_vec_pretty(value)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| SyncError::new("Invalid file path."))?;
    fs::create_dir_all(parent)?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".writing-")
        .tempfile_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.flush()?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub(crate) fn read_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

pub(crate) fn valid_session_id(sid: &str) -> Result<&str> {
    if let Some(suffix) = sid.strip_prefix("ses_")
        && (1..=200).contains(&suffix.len())
        && suffix
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    {
        return Ok(sid);
    }
    Err(SyncError::new("Invalid session ID."))
}

pub(crate) fn session_file_id(name: &str) -> Option<&str> {
    let name = name.strip_prefix("sessions/")?;
    let sid = name
        .strip_suffix(".json.gz")
        .or_else(|| name.strip_suffix(".json"))?;
    valid_session_id(sid).ok()
}

pub(crate) fn info_id(info: &Value) -> Result<&str> {
    valid_session_id(
        info.get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| SyncError::new("Invalid session ID."))?,
    )
}

pub(crate) fn validate_transcript<'a>(value: &'a Value, sid: &str) -> Result<&'a Value> {
    valid_session_id(sid)?;
    let Some(object) = value.as_object() else {
        return Err(SyncError::new(format!(
            "Invalid OpenCode transcript for {sid}."
        )));
    };
    if object.len() != 2 || !object.contains_key("info") || !object.contains_key("messages") {
        return Err(SyncError::new(format!(
            "Invalid OpenCode transcript for {sid}."
        )));
    }
    if !value["info"].is_object() || value["info"]["id"].as_str() != Some(sid) {
        return Err(SyncError::new(format!(
            "Transcript does not match session {sid}."
        )));
    }
    if !value["messages"]
        .as_array()
        .is_some_and(|messages| messages.iter().all(Value::is_object))
    {
        return Err(SyncError::new(format!("Invalid messages for {sid}.")));
    }
    if let Some(parent) = value["info"]
        .get("parentID")
        .filter(|value| !value.is_null())
    {
        valid_session_id(
            parent
                .as_str()
                .ok_or_else(|| SyncError::new("Invalid session ID."))?,
        )?;
    }
    session_meta(&value["info"])?;
    Ok(value)
}

pub(crate) fn session_meta(info: &Value) -> Result<Map<String, Value>> {
    let sid = info_id(info)?;
    for key in ["time", "location"] {
        if info
            .get(key)
            .is_some_and(|value| !value.is_null() && !value.is_object())
        {
            return Err(SyncError::new("Invalid OpenCode session metadata."));
        }
    }
    let title = info
        .get("title")
        .filter(|value| value.as_str().is_some_and(|title| !title.is_empty()))
        .cloned()
        .unwrap_or_else(|| json!(sid));
    let archived = info["time"]
        .get("archived")
        .is_some_and(|value| match value {
            Value::Null => false,
            Value::Bool(value) => *value,
            Value::Number(value) => value.as_f64() != Some(0.0),
            _ => true,
        });
    Ok(json!({
        "id": sid,
        "title": title,
        "project_id": info["projectID"],
        "directory": info["location"]["directory"],
        "parent_id": info["parentID"],
        "created": info["time"]["created"],
        "updated": info["time"]["updated"],
        "archived": archived,
    })
    .as_object()
    .expect("objet JSON")
    .clone())
}

impl Repository {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().canonicalize()?;
        if !root.is_dir() {
            return Err(SyncError::new("Repository folder does not exist."));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    pub(crate) fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }

    pub(crate) fn index_path(&self) -> PathBuf {
        self.root.join("index.json")
    }

    pub(crate) fn state_path(&self) -> PathBuf {
        self.root.join(".state.json")
    }

    pub(crate) fn log_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub(crate) fn lock(&self) -> Result<RepoLock> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = options.open(self.root.join(".lock"))?;
        file.try_lock_exclusive().map_err(|error| {
            if error.kind() == std::io::ErrorKind::WouldBlock {
                SyncError::new("A backup or restore is already running.")
            } else {
                error.into()
            }
        })?;
        Ok(RepoLock { _file: file })
    }

    pub(crate) fn session_path(&self, relative: &str) -> Result<PathBuf> {
        if session_file_id(relative).is_none() {
            return Err(SyncError::new("Invalid transcript path."));
        }
        let path = self.root.join(relative);
        // Reject broken symlinks too: canonicalize alone cannot resolve them.
        for candidate in [self.sessions_dir(), path.clone()] {
            match fs::symlink_metadata(candidate) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(SyncError::new(
                        "Transcript symlinks are not allowed, including the sessions directory.",
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(path)
    }

    pub fn load_index(&self) -> Result<Value> {
        let mut index = if self.index_path().is_file() {
            read_json(&self.index_path())?
        } else {
            json!({"format": "opencode-git-sync", "version": 1, "sessions": {}})
        };
        if index.get("format").and_then(Value::as_str) != Some("opencode-git-sync")
            || index.get("version").and_then(Value::as_u64) != Some(1)
            || !index.get("sessions").is_some_and(Value::is_object)
        {
            return Err(SyncError::new(
                "index.json is invalid or incompatible; it has not been overwritten.",
            ));
        }
        let records = index["sessions"].as_object_mut().expect("validated index");
        for (sid, record) in records.iter() {
            valid_session_id(sid)?;
            let file = record
                .get("file")
                .and_then(Value::as_str)
                .ok_or_else(|| SyncError::new("Invalid index entry."))?;
            if session_file_id(file) != Some(sid) {
                return Err(SyncError::new("Index file does not match its session."));
            }
            if let Some(parent) = record.get("parent_id").filter(|value| !value.is_null()) {
                valid_session_id(
                    parent
                        .as_str()
                        .ok_or_else(|| SyncError::new("Invalid index entry."))?,
                )?;
            }
            self.session_path(file)?;
        }

        let entries = match fs::read_dir(self.sessions_dir()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(index),
            Err(error) => return Err(error.into()),
        };
        let mut paths = entries.collect::<std::io::Result<Vec<_>>>()?;
        paths.sort_by_key(|entry| entry.file_name());
        for entry in paths {
            let relative = format!("sessions/{}", entry.file_name().to_string_lossy());
            let Some(sid) = session_file_id(&relative) else {
                continue;
            };
            if let Some(record) = records.get(sid)
                && self
                    .session_path(record["file"].as_str().expect("validated entry"))?
                    .is_file()
            {
                continue;
            }
            // Recover orphaned exports, including interrupted JSON/gzip transitions.
            let transcript = self.read_transcript(&relative)?;
            let raw = json_bytes(&transcript)?;
            let mut record = records
                .get(sid)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            record.extend(session_meta(&transcript["info"])?);
            let modified: OffsetDateTime = fs::metadata(self.session_path(&relative)?)?
                .modified()?
                .into();
            record.extend(
                json!({
                    "present_locally": true,
                    "file": relative,
                    "sha256": format!("{:x}", Sha256::digest(&raw)),
                    "bytes": raw.len(),
                    "backed_up_at": format_timestamp(modified)?,
                })
                .as_object()
                .expect("objet JSON")
                .clone(),
            );
            records.insert(sid.to_owned(), Value::Object(record));
        }
        Ok(index)
    }

    pub(crate) fn save_index(&self, index: &Value) -> Result<()> {
        atomic_write(&self.index_path(), &json_bytes(index)?)
    }

    pub fn load_state(&self) -> Result<Value> {
        if !self.state_path().is_file() {
            return Ok(json!({}));
        }
        let state = read_json(&self.state_path())?;
        if !state.is_object() {
            return Err(SyncError::new(
                "Invalid local state; it has not been overwritten.",
            ));
        }
        Ok(state)
    }

    pub(crate) fn save_state(&self, patch: Value) -> Result<Value> {
        let mut state = self.load_state()?;
        state.as_object_mut().expect("validated state").extend(
            patch
                .as_object()
                .ok_or_else(|| SyncError::new("Invalid local state."))?
                .clone(),
        );
        atomic_write(&self.state_path(), &json_bytes(&state)?)?;
        Ok(state)
    }

    pub(crate) fn needs_export(&self, info: &Value, existing: Option<&Value>) -> Result<bool> {
        let Some(existing) = existing else {
            return Ok(true);
        };
        let Some(file) = existing.get("file").and_then(Value::as_str) else {
            return Ok(true);
        };
        if !self.session_path(file)?.is_file() {
            return Ok(true);
        }
        let meta = session_meta(info)?;
        Ok([
            "updated",
            "title",
            "project_id",
            "directory",
            "parent_id",
            "archived",
        ]
        .iter()
        .any(|key| existing.get(*key) != meta.get(*key)))
    }

    pub fn write_transcript(&self, sid: &str, transcript: &Value) -> Result<StoredTranscript> {
        self.write_transcript_with_limits(
            sid,
            transcript,
            GZIP_THRESHOLD_BYTES,
            GITHUB_MAX_FILE_BYTES,
        )
    }

    pub(crate) fn write_transcript_with_limits(
        &self,
        sid: &str,
        transcript: &Value,
        threshold: usize,
        max_compressed: usize,
    ) -> Result<StoredTranscript> {
        validate_transcript(transcript, sid)?;
        let plain = format!("sessions/{sid}.json");
        let compressed = format!("sessions/{sid}.json.gz");
        let plain_path = self.session_path(&plain)?;
        let compressed_path = self.session_path(&compressed)?;
        let raw = json_bytes(transcript)?;
        let sha256 = format!("{:x}", Sha256::digest(&raw));
        let (file, obsolete) = if raw.len() >= threshold {
            let mut encoder = GzBuilder::new()
                .mtime(0)
                .write(Vec::new(), Compression::new(6));
            encoder.write_all(&raw)?;
            let bytes = encoder.finish()?;
            if bytes.len() >= max_compressed {
                return Err(SyncError::new(format!(
                    "Session {sid} exceeds GitHub's 100 MiB file limit, even compressed."
                )));
            }
            atomic_write(&compressed_path, &bytes)?;
            (compressed, plain_path)
        } else {
            atomic_write(&plain_path, &raw)?;
            (plain, compressed_path)
        };
        if obsolete.exists() {
            fs::remove_file(obsolete)?;
        }
        Ok(StoredTranscript {
            file,
            sha256,
            bytes: raw.len(),
        })
    }

    pub fn read_transcript(&self, relative: &str) -> Result<Value> {
        let sid =
            session_file_id(relative).ok_or_else(|| SyncError::new("Invalid transcript path."))?;
        let path = self.session_path(relative)?;
        if !path.is_file() {
            return Err(SyncError::new("Session file not found."));
        }
        let mut raw = Vec::new();
        if relative.ends_with(".gz") {
            MultiGzDecoder::new(File::open(path)?).read_to_end(&mut raw)?;
        } else {
            raw = fs::read(path)?;
        }
        let transcript = serde_json::from_slice(&raw)?;
        validate_transcript(&transcript, sid)?;
        Ok(transcript)
    }

    pub fn list(&self, search: Option<&str>) -> Result<Value> {
        let index = self.load_index()?;
        let mut records: Vec<_> = index["sessions"]
            .as_object()
            .expect("validated index")
            .iter()
            .collect();
        records.sort_by(|a, b| {
            let updated = |record: &Value| record["updated"].as_f64().unwrap_or(0.0);
            updated(b.1).total_cmp(&updated(a.1))
        });
        let needle = search.unwrap_or("").to_lowercase();
        let sessions: Vec<_> = records
            .into_iter()
            .filter(|(sid, record)| {
                let haystack = format!(
                    "{sid} {} {}",
                    record["title"].as_str().unwrap_or(""),
                    record["directory"].as_str().unwrap_or("")
                )
                .to_lowercase();
                needle.is_empty() || haystack.contains(&needle)
            })
            .map(|(sid, record)| {
                json!({
                    "id": sid, "title": record["title"], "directory": record["directory"],
                    "parent_id": record["parent_id"], "present_locally": record["present_locally"],
                })
            })
            .collect();
        Ok(json!({"count": sessions.len(), "sessions": sessions}))
    }
}
