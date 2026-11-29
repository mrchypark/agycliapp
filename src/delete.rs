//! Exact-ID conversation deletion through the `agy` CLI.

use std::{
    env, fmt, fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandReport {
    pub stdout: String,
    pub stderr: String,
}

pub fn preview_matches(report: &CommandReport, id: &str) -> bool {
    report
        .stdout
        .lines()
        .any(|line| line.trim_start().starts_with("Matched 1 conversation(s)"))
        && report.stdout.lines().any(|line| {
            line.split_whitespace()
                .next()
                .is_some_and(|word| word.eq_ignore_ascii_case(id))
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteError {
    CliNotFound,
    InvalidId,
    ConfirmationRequired,
    Timeout,
    Start(std::io::ErrorKind),
    Failed { code: Option<i32>, stderr: String },
}

impl fmt::Display for DeleteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CliNotFound => write!(f, "Unable to find the agy CLI."),
            Self::InvalidId => write!(f, "A full UUID conversation ID is required."),
            Self::ConfirmationRequired => {
                write!(f, "User confirmation is required before deletion.")
            }
            Self::Timeout => write!(f, "CLI 응답 시간이 초과됐습니다."),
            Self::Start(_) => write!(f, "Unable to start the agy CLI."),
            Self::Failed { code, stderr } => {
                write!(f, "The agy CLI did not delete the conversation")?;
                if let Some(code) = code {
                    write!(f, " (exit code {code})")?;
                }
                if !stderr.trim().is_empty() {
                    write!(f, ": {}", stderr.trim())?;
                }
                write!(f, ".")
            }
        }
    }
}

impl std::error::Error for DeleteError {}

/// Locate an executable `agy` command in `PATH`.
pub fn locate_cli() -> Result<PathBuf, DeleteError> {
    let from_path = env::var_os("PATH").and_then(|path| find_cli_in_paths(env::split_paths(&path)));
    from_path
        .or_else(|| {
            let name = if cfg!(windows) { "agy.exe" } else { "agy" };
            dirs::home_dir()
                .map(|home| home.join(".local/bin").join(name))
                .filter(|path| is_executable(path))
        })
        .ok_or(DeleteError::CliNotFound)
}

pub struct Handle(Arc<Mutex<Child>>);
impl Drop for Handle {
    fn drop(&mut self) {
        if let Ok(mut child) = self.0.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub fn start_preview(
    cli: &Path,
    id: &str,
) -> Result<(Handle, Receiver<Result<CommandReport, DeleteError>>), DeleteError> {
    start(cli, id, &["conversations", "clean", "--dry-run"])
}

pub fn start_delete(
    cli: &Path,
    id: &str,
    user_confirmed: bool,
) -> Result<(Handle, Receiver<Result<CommandReport, DeleteError>>), DeleteError> {
    if !user_confirmed {
        return Err(DeleteError::ConfirmationRequired);
    }
    start(cli, id, &["conversations", "clean", "--yes"])
}

#[cfg(test)]
pub fn preview(cli: &Path, id: &str) -> Result<CommandReport, DeleteError> {
    let (_handle, events) = start_preview(cli, id)?;
    events
        .recv_timeout(Duration::from_secs(16))
        .map_err(|_| DeleteError::Timeout)?
}

#[cfg(test)]
pub fn delete(cli: &Path, id: &str, user_confirmed: bool) -> Result<CommandReport, DeleteError> {
    let (_handle, events) = start_delete(cli, id, user_confirmed)?;
    events
        .recv_timeout(Duration::from_secs(16))
        .map_err(|_| DeleteError::Timeout)?
}

fn start(
    cli: &Path,
    id: &str,
    args: &[&str],
) -> Result<(Handle, Receiver<Result<CommandReport, DeleteError>>), DeleteError> {
    if !is_full_uuid(id) {
        return Err(DeleteError::InvalidId);
    }
    let mut child = Command::new(cli)
        .args(args)
        .arg(id)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| DeleteError::Start(e.kind()))?;
    let stdout = child
        .stdout
        .take()
        .ok_or(DeleteError::Start(std::io::ErrorKind::BrokenPipe))?;
    let stderr = child
        .stderr
        .take()
        .ok_or(DeleteError::Start(std::io::ErrorKind::BrokenPipe))?;
    let child = Arc::new(Mutex::new(child));
    let worker = child.clone();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let out = thread::spawn(move || {
            let mut data = Vec::new();
            let _ = stdout.take(262144).read_to_end(&mut data);
            data
        });
        let err = thread::spawn(move || {
            let mut data = Vec::new();
            let _ = stderr.take(262144).read_to_end(&mut data);
            data
        });
        let deadline = Instant::now() + Duration::from_secs(15);
        let status = loop {
            let outcome = match worker.lock() {
                Ok(mut child) => child.try_wait(),
                Err(_) => {
                    let _ = tx.send(Err(DeleteError::Start(std::io::ErrorKind::Other)));
                    return;
                }
            };
            match outcome {
                Ok(Some(status)) => break Ok(status),
                Err(e) => break Err(DeleteError::Start(e.kind())),
                Ok(None) if Instant::now() >= deadline => {
                    if let Ok(mut child) = worker.lock() {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    break Err(DeleteError::Timeout);
                }
                Ok(None) => thread::sleep(Duration::from_millis(40)),
            }
        };
        let stdout = String::from_utf8_lossy(&out.join().unwrap_or_default()).into_owned();
        let stderr = String::from_utf8_lossy(&err.join().unwrap_or_default()).into_owned();
        let result = match status {
            Ok(status) if status.success() => Ok(CommandReport { stdout, stderr }),
            Ok(status) => Err(DeleteError::Failed {
                code: status.code(),
                stderr,
            }),
            Err(error) => Err(error),
        };
        let _ = tx.send(result);
    });
    Ok((Handle(child), rx))
}

fn find_cli_in_paths(paths: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let name = if cfg!(windows) { "agy.exe" } else { "agy" };
    paths
        .into_iter()
        .map(|directory| directory.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        return fs::metadata(path)
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false);
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn is_full_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && [8, 13, 18, 23]
            .into_iter()
            .all(|index| bytes[index] == b'-')
        && bytes
            .iter()
            .enumerate()
            .all(|(index, byte)| matches!(index, 8 | 13 | 18 | 23) || byte.is_ascii_hexdigit())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        sync::atomic::{AtomicUsize, Ordering},
    };

    const ID: &str = "123e4567-e89b-12d3-a456-426614174000";
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Fixture {
        root: PathBuf,
        cli: PathBuf,
        log: PathBuf,
    }

    impl Fixture {
        fn new(exit_code: i32) -> Self {
            let root = env::temp_dir().join(format!(
                "antigravity-viewer-delete-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&root).unwrap();
            let cli = root.join("agy");
            let log = root.join("arguments");
            fs::write(
                &cli,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\nprintf 'cli error' >&2\nexit {}\n",
                    log.display(),
                    exit_code
                ),
            )
            .unwrap();
            fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
            Self { root, cli, log }
        }

        fn arguments(&self) -> Vec<String> {
            fs::read_to_string(&self.log)
                .unwrap()
                .lines()
                .map(str::to_owned)
                .collect()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn locates_an_executable_cli() {
        let fixture = Fixture::new(0);
        assert_eq!(
            find_cli_in_paths([fixture.root.clone()]),
            Some(fixture.cli.clone())
        );
    }

    #[test]
    fn preview_passes_only_the_dry_run_command_and_id() {
        let fixture = Fixture::new(0);
        let report = preview(&fixture.cli, ID).unwrap();
        assert_eq!(report.stderr, "cli error");
        assert_eq!(
            fixture.arguments(),
            ["conversations", "clean", "--dry-run", ID]
        );
    }

    #[test]
    fn delete_requires_ui_confirmation() {
        let fixture = Fixture::new(0);
        assert_eq!(
            delete(&fixture.cli, ID, false),
            Err(DeleteError::ConfirmationRequired)
        );
        assert!(!fixture.log.exists());
    }

    #[test]
    fn delete_passes_one_exact_id_after_confirmation() {
        let fixture = Fixture::new(0);
        delete(&fixture.cli, ID, true).unwrap();
        assert_eq!(fixture.arguments(), ["conversations", "clean", "--yes", ID]);
    }

    #[test]
    fn rejects_invalid_ids_before_starting_the_cli() {
        let fixture = Fixture::new(0);
        assert_eq!(preview(&fixture.cli, "all"), Err(DeleteError::InvalidId));
        assert!(!fixture.log.exists());
    }

    #[test]
    fn preview_must_match_exactly_one_requested_id() {
        let good = CommandReport {
            stdout: format!("Matched 1 conversation(s) to delete:\n  {ID}  0 B\n"),
            stderr: String::new(),
        };
        assert!(preview_matches(&good, ID));
        let wrong = CommandReport {
            stdout: format!("Matched 2 conversation(s) to delete:\n  {ID}  0 B\n"),
            stderr: String::new(),
        };
        assert!(!preview_matches(&wrong, ID));
        assert!(!preview_matches(
            &good,
            "123e4567-e89b-12d3-a456-426614174001"
        ));
    }

    #[test]
    fn reports_cli_failure() {
        let fixture = Fixture::new(17);
        assert_eq!(
            delete(&fixture.cli, ID, true),
            Err(DeleteError::Failed {
                code: Some(17),
                stderr: "cli error".into(),
            })
        );
    }
}
