use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::storage::{atomic_write, info_id, json_bytes, valid_session_id};
use crate::{Repository, Result, SessionSource, SyncError};

#[derive(Clone, Debug)]
pub struct RestoreOptions {
    pub directory: PathBuf,
    pub children: bool,
    pub apply: bool,
}

#[derive(Clone, Debug, Default)]
pub struct RestoreAllOptions {
    pub directory: Option<PathBuf>,
    pub fallback_directory: Option<PathBuf>,
    pub apply: bool,
}

impl Repository {
    pub fn restore(
        &self,
        source: &impl SessionSource,
        sid: &str,
        options: RestoreOptions,
    ) -> Result<Value> {
        valid_session_id(sid)?;
        let directory = resolve_target_directory(&options.directory)?;
        let _lock = self.lock()?;
        let index = self.load_index()?;
        let records = index["sessions"].as_object().expect("validated index");
        if !records.contains_key(sid) {
            return Err(SyncError::new(format!(
                "Session {sid} not found in index.json."
            )));
        }
        let order = import_order(records, sid, options.children)?;
        // Validate every planned transcript before the first import.
        for item in &order {
            self.validate_restore_transcript(records, item)?;
        }
        let existing = existing_sessions(source)?;
        let collisions: Vec<_> = order
            .iter()
            .filter(|item| existing.contains(*item))
            .cloned()
            .collect();
        if !collisions.is_empty() {
            return Err(SyncError::new(format!(
                "Session(s) already present in OpenCode: {}",
                collisions.join(", ")
            )));
        }
        let mut result =
            json!({"preview": !options.apply, "directory": directory, "import_order": order});
        if !options.apply {
            return Ok(result);
        }

        std::fs::create_dir_all(self.tmp_dir())?;
        let temporary = tempfile::Builder::new()
            .prefix("restore-")
            .tempdir_in(self.tmp_dir())?;
        let mut imported = Vec::new();
        for item in &order {
            let file = self.write_sanitized_copy(records, item, temporary.path())?;
            let import = source.import_session(&file, &directory);
            let _ = std::fs::remove_file(&file);
            import?;
            imported.push(item.clone());
        }
        result["imported"] = json!(imported);
        Ok(result)
    }

    pub fn restore_all(
        &self,
        source: &impl SessionSource,
        options: RestoreAllOptions,
    ) -> Result<Value> {
        if options.directory.is_some() && options.fallback_directory.is_some() {
            return Err(SyncError::new(
                "--directory and --fallback-directory cannot be combined.",
            ));
        }
        let override_directory = options
            .directory
            .as_deref()
            .map(resolve_target_directory)
            .transpose()?;
        let fallback_directory = options
            .fallback_directory
            .as_deref()
            .map(resolve_target_directory)
            .transpose()?;

        let _lock = self.lock()?;
        let index = self.load_index()?;
        let records = index["sessions"].as_object().expect("validated index");
        let all_order = import_order_all(records)?;
        let existing = existing_sessions(source)?;

        let mut order = Vec::new();
        let mut skipped_existing = Vec::new();
        for item in all_order {
            if existing.contains(&item) {
                skipped_existing.push(item);
            } else {
                order.push(item);
            }
        }

        // Validate all planned transcripts and target directories before importing.
        let mut directories = BTreeMap::new();
        let mut missing_directories = BTreeSet::new();
        for item in &order {
            self.validate_restore_transcript(records, item)?;
            let target = resolve_session_directory(
                &records[item],
                override_directory.as_deref(),
                fallback_directory.as_deref(),
            )?;
            match target {
                Some(directory) => {
                    directories.insert(item.clone(), directory);
                }
                None => {
                    let missing = records[item]
                        .get("directory")
                        .and_then(Value::as_str)
                        .filter(|path| !path.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| "(no original directory)".to_owned());
                    missing_directories.insert(missing);
                }
            }
        }
        if !missing_directories.is_empty() {
            let sample: Vec<_> = missing_directories.iter().take(5).cloned().collect();
            let extra = missing_directories.len().saturating_sub(sample.len());
            let suffix = if extra > 0 {
                format!(" (+{extra} more)")
            } else {
                String::new()
            };
            return Err(SyncError::new(format!(
                "Original directory(s) not found: {}{suffix}. Create them or use --fallback-directory <directory> or --directory <directory>.",
                sample.join(", ")
            )));
        }

        let mut result = json!({
            "all": true,
            "preview": !options.apply,
            "total_backed_up": records.len(),
            "import_order": order,
            "skipped_existing": skipped_existing,
            "directories": directories,
        });
        if !options.apply {
            return Ok(result);
        }

        let mut imported = Vec::new();
        let mut errors = Vec::new();
        let mut failed = HashSet::new();
        if !order.is_empty() {
            std::fs::create_dir_all(self.tmp_dir())?;
            let temporary = tempfile::Builder::new()
                .prefix("restore-")
                .tempdir_in(self.tmp_dir())?;
            for item in &order {
                if let Some(parent_id) = parent(&records[item])
                    && failed.contains(parent_id)
                {
                    failed.insert(item.clone());
                    errors.push(format!(
                        "{item}: parent session {parent_id} was not imported."
                    ));
                    continue;
                }
                let file = self.write_sanitized_copy(records, item, temporary.path())?;
                let import = source.import_session(&file, &directories[item]);
                let _ = std::fs::remove_file(&file);
                match import {
                    Ok(()) => imported.push(item.clone()),
                    Err(error) if error.recoverable_export_error() => {
                        failed.insert(item.clone());
                        errors.push(format!("{item}: {error}"));
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        result["imported"] = json!(imported);
        result["errors"] = json!(errors);
        Ok(result)
    }

    fn validate_restore_transcript(
        &self,
        records: &Map<String, Value>,
        sid: &str,
    ) -> Result<Value> {
        let transcript =
            self.read_transcript(records[sid]["file"].as_str().expect("validated entry"))?;
        if transcript["info"]
            .get("parentID")
            .filter(|value| !value.is_null())
            != records[sid]
                .get("parent_id")
                .filter(|value| !value.is_null())
        {
            return Err(SyncError::new(
                "Transcript parent/child relationship does not match the index.",
            ));
        }
        if let Some(expected) = records[sid].get("sha256") {
            let actual = format!("{:x}", Sha256::digest(json_bytes(&transcript)?));
            if expected.as_str() != Some(actual.as_str()) {
                return Err(SyncError::new(format!(
                    "Transcript checksum mismatch for {sid}."
                )));
            }
        }
        Ok(transcript)
    }

    fn write_sanitized_copy(
        &self,
        records: &Map<String, Value>,
        sid: &str,
        temporary_dir: &Path,
    ) -> Result<PathBuf> {
        let mut transcript = self.validate_restore_transcript(records, sid)?;
        transcript["info"]
            .as_object_mut()
            .expect("validated transcript")
            .remove("permissions");
        let file = temporary_dir.join(format!("{sid}.json"));
        atomic_write(&file, &json_bytes(&transcript)?)?;
        Ok(file)
    }
}

fn resolve_target_directory(directory: &Path) -> Result<PathBuf> {
    let directory = expand_home(directory)?;
    if !directory.is_dir() {
        return Err(SyncError::new(format!(
            "Target directory does not exist: {}",
            directory.display()
        )));
    }
    Ok(directory.canonicalize()?)
}

fn resolve_session_directory(
    record: &Value,
    override_directory: Option<&Path>,
    fallback_directory: Option<&Path>,
) -> Result<Option<PathBuf>> {
    if let Some(directory) = override_directory {
        return Ok(Some(directory.to_path_buf()));
    }
    if let Some(raw) = record.get("directory").and_then(Value::as_str) {
        let path = Path::new(raw);
        if !raw.is_empty() && path.is_absolute() && path.is_dir() {
            return Ok(Some(path.canonicalize()?));
        }
    }
    Ok(fallback_directory.map(Path::to_path_buf))
}

fn existing_sessions(source: &impl SessionSource) -> Result<HashSet<String>> {
    source
        .list_sessions()?
        .iter()
        .map(|info| info_id(info).map(str::to_owned))
        .collect()
}

fn expand_home(directory: &Path) -> Result<PathBuf> {
    if let Ok(relative) = directory.strip_prefix("~") {
        let home = dirs::home_dir().ok_or_else(|| SyncError::new("Home directory not found."))?;
        return Ok(home.join(relative));
    }
    Ok(directory.to_path_buf())
}

fn parent(record: &Value) -> Option<&str> {
    record.get("parent_id").and_then(Value::as_str)
}

pub(crate) fn import_order(
    records: &Map<String, Value>,
    sid: &str,
    children: bool,
) -> Result<Vec<String>> {
    let mut selected = BTreeSet::from([sid.to_owned()]);
    if children {
        loop {
            let added: Vec<_> = records
                .iter()
                .filter(|(id, record)| {
                    !selected.contains(*id)
                        && parent(record).is_some_and(|parent| selected.contains(parent))
                })
                .map(|(id, _)| id.clone())
                .collect();
            if added.is_empty() {
                break;
            }
            selected.extend(added);
        }
    }
    topological_order(records, selected)
}

pub(crate) fn import_order_all(records: &Map<String, Value>) -> Result<Vec<String>> {
    let selected = records.keys().cloned().collect();
    topological_order(records, selected)
}

fn topological_order(
    records: &Map<String, Value>,
    selected: BTreeSet<String>,
) -> Result<Vec<String>> {
    let mut order = Vec::new();
    let mut visiting = HashSet::new();
    let mut visited = HashSet::new();
    // Iterative traversal avoids overflowing the stack on deep parent chains.
    for selected in selected {
        let mut stack = vec![(selected, false)];
        while let Some((current, expanded)) = stack.pop() {
            if visited.contains(&current) {
                continue;
            }
            if expanded {
                visiting.remove(&current);
                visited.insert(current.clone());
                order.push(current);
                continue;
            }
            if !visiting.insert(current.clone()) {
                return Err(SyncError::new("Parent/child cycle detected."));
            }
            let record = records.get(&current).ok_or_else(|| {
                SyncError::new(format!("Parent session missing from the backup: {current}"))
            })?;
            stack.push((current, true));
            if let Some(parent) = parent(record) {
                stack.push((parent.to_owned(), false));
            }
        }
    }
    Ok(order)
}
