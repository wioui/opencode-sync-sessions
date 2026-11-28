use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use plist::{Dictionary, Value as PlistValue};
use serde_json::{Value, json};

use crate::process::checked;
use crate::storage::atomic_write;
use crate::{CommandRunner, CommandSpec, Repository, Result, SyncError};

pub const AGENT_LABEL: &str = "ai.opencode.sync-sessions";
pub const DEFAULT_INTERVAL_SECONDS: u64 = 86400;

pub struct LaunchAgent<'a, R> {
    pub(crate) repo: &'a Repository,
    pub(crate) runner: &'a R,
    pub(crate) home: PathBuf,
    pub(crate) executable: PathBuf,
    pub(crate) macos: bool,
    pub(crate) uid: u32,
}

impl<'a, R: CommandRunner> LaunchAgent<'a, R> {
    pub fn new(repo: &'a Repository, runner: &'a R) -> Result<Self> {
        let home = dirs::home_dir().ok_or_else(|| SyncError::new("Home directory not found."))?;
        let executable = std::env::current_exe()?.canonicalize()?;
        #[cfg(unix)]
        // SAFETY: getuid has no pointers or preconditions and does not mutate state.
        let uid = unsafe { libc::getuid() };
        #[cfg(not(unix))]
        let uid = 0;
        Ok(Self {
            repo,
            runner,
            home,
            executable,
            macos: cfg!(target_os = "macos"),
            uid,
        })
    }

    pub(crate) fn plist_path(&self) -> PathBuf {
        self.home
            .join("Library/LaunchAgents")
            .join(format!("{AGENT_LABEL}.plist"))
    }

    fn domain(&self) -> String {
        format!("gui/{}", self.uid)
    }

    fn owns_job(&self, job: &PlistValue) -> bool {
        let Some(job_dict) = job.as_dictionary() else {
            return false;
        };
        if job_dict.get("Label").and_then(PlistValue::as_string) != Some(AGENT_LABEL) {
            return false;
        }
        let Some(args) = job_dict
            .get("ProgramArguments")
            .and_then(PlistValue::as_array)
        else {
            return false;
        };
        let Some(executable) = args.first().and_then(PlistValue::as_string) else {
            return false;
        };
        let known_binary = [
            self.executable.clone(),
            self.repo.root().join("target/release/opencode-sync"),
            self.repo.root().join("target/debug/opencode-sync"),
        ]
        .iter()
        .any(|known| Path::new(executable) == known);
        known_binary
            && args.len() == 5
            && args[1].as_string() == Some("--repo")
            && args[2]
                .as_string()
                .is_some_and(|root| Path::new(root) == self.repo.root())
            && args[3].as_string() == Some("sync")
            && args[4].as_string() == Some("--scheduled")
    }

    pub fn status(&self) -> Result<Value> {
        let path = self.plist_path();
        let mut status = json!({"installed": path.is_file(), "loaded": false});
        if !path.is_file() || !self.macos {
            return Ok(status);
        }
        let job = PlistValue::from_file(&path)?;
        status["interval_seconds"] = json!(
            job.as_dictionary()
                .and_then(|job| job.get("StartInterval"))
                .and_then(PlistValue::as_unsigned_integer)
        );
        let output = self.runner.run(
            &CommandSpec::new(
                "/bin/launchctl",
                ["print", &format!("{}/{AGENT_LABEL}", self.domain())],
                self.repo.root(),
            )
            .timeout(10),
        )?;
        status["loaded"] = json!(output.code == Some(0));
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if let Some(code) = line
                .trim()
                .strip_prefix("last exit code = ")
                .and_then(|code| code.parse::<i32>().ok())
            {
                status["last_exit_code"] = json!(code);
            }
        }
        let error_log = self.repo.log_dir().join("sync-error.log");
        if error_log.is_file()
            && status["last_exit_code"]
                .as_i64()
                .is_some_and(|code| code != 0)
        {
            let mut stream = File::open(error_log)?;
            stream.seek(SeekFrom::Start(
                stream.metadata()?.len().saturating_sub(8192),
            ))?;
            let mut tail = Vec::new();
            stream.read_to_end(&mut tail)?;
            let denied = tail
                .windows(b"Operation not permitted".len())
                .any(|window| window == b"Operation not permitted");
            status["macos_disk_permission_required"] = json!(denied);
        }
        Ok(status)
    }

    pub fn install(&self, interval: u64) -> Result<Value> {
        if !self.macos || interval < 60 {
            return Err(SyncError::new(
                "Automatic scheduling requires macOS and an interval of at least 60 seconds.",
            ));
        }
        if !self.repo.load_state()?["last_success_at"]
            .as_str()
            .is_some_and(|date| !date.is_empty())
        {
            return Err(SyncError::new(
                "A first complete remote backup must succeed before enabling automatic scheduling.",
            ));
        }
        let path = self.plist_path();
        if path.exists() {
            let previous = PlistValue::from_file(&path)?;
            if !self.owns_job(&previous) {
                return Err(SyncError::new(
                    "An unknown LaunchAgent uses this name; it has not been changed.",
                ));
            }
        }
        fs::create_dir_all(self.repo.log_dir())?;
        let string = |path: &Path| PlistValue::String(path.to_string_lossy().into_owned());
        let mut job = Dictionary::new();
        job.insert("Label".into(), PlistValue::String(AGENT_LABEL.into()));
        job.insert(
            "ProgramArguments".into(),
            PlistValue::Array(vec![
                string(&self.executable),
                PlistValue::String("--repo".into()),
                string(self.repo.root()),
                PlistValue::String("sync".into()),
                PlistValue::String("--scheduled".into()),
            ]),
        );
        job.insert("WorkingDirectory".into(), string(self.repo.root()));
        job.insert("StartInterval".into(), PlistValue::Integer(interval.into()));
        job.insert("RunAtLoad".into(), PlistValue::Boolean(true));
        job.insert(
            "ProcessType".into(),
            PlistValue::String("Background".into()),
        );
        job.insert("Umask".into(), PlistValue::Integer(0o077_u64.into()));
        let mut environment = Dictionary::new();
        let mut paths = vec![
            self.home.join(".cargo/bin"),
            self.home.join(".opencode/bin"),
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
            PathBuf::from("/usr/sbin"),
            PathBuf::from("/sbin"),
        ];
        if let Some(path) = std::env::var_os("PATH") {
            paths.extend(std::env::split_paths(&path));
        }
        let search_path = std::env::join_paths(paths)
            .map_err(|_| SyncError::new("Cannot construct PATH for the backup job."))?;
        environment.insert(
            "PATH".into(),
            PlistValue::String(search_path.to_string_lossy().into_owned()),
        );
        environment.insert("HOME".into(), string(&self.home));
        job.insert(
            "EnvironmentVariables".into(),
            PlistValue::Dictionary(environment),
        );
        job.insert(
            "StandardOutPath".into(),
            string(&self.repo.log_dir().join("sync.log")),
        );
        job.insert(
            "StandardErrorPath".into(),
            string(&self.repo.log_dir().join("sync-error.log")),
        );
        let mut bytes = Vec::new();
        PlistValue::Dictionary(job).to_writer_xml(&mut bytes)?;

        if path.exists() {
            self.bootout(&path)?;
        }
        atomic_write(&path, &bytes)?;
        checked(
            self.runner,
            &CommandSpec::new(
                "/bin/launchctl",
                [
                    "bootstrap".as_ref(),
                    self.domain().as_ref(),
                    path.as_os_str(),
                ],
                self.repo.root(),
            ),
        )?;
        Ok(json!({"installed": path, "interval_seconds": interval}))
    }

    fn bootout(&self, path: &Path) -> Result<()> {
        self.runner.run(&CommandSpec::new(
            "/bin/launchctl",
            ["bootout".as_ref(), self.domain().as_ref(), path.as_os_str()],
            self.repo.root(),
        ))?;
        Ok(())
    }

    pub fn uninstall(&self) -> Result<Value> {
        let path = self.plist_path();
        if path.exists() {
            if !self.macos {
                return Err(SyncError::new("Automatic scheduling requires macOS."));
            }
            if !self.owns_job(&PlistValue::from_file(&path)?) {
                return Err(SyncError::new(
                    "An unknown LaunchAgent uses this name; it has not been changed.",
                ));
            }
            self.bootout(&path)?;
            fs::remove_file(path)?;
        }
        Ok(json!({"installed": false}))
    }
}
