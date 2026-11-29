use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

const APP_DIRECTORY: &str = "antigravity-viewer";
const FILE_NAME: &str = "projects.json";
static TEMPORARY_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Load the saved project paths. A missing registry contains no projects.
pub fn load() -> Result<Vec<PathBuf>, String> {
    load_from(&storage_path()?)
}

/// Save project paths in deterministic order without changing the paths.
pub fn save(paths: &[PathBuf]) -> Result<(), String> {
    save_to(&storage_path()?, paths)
}

fn storage_path() -> Result<PathBuf, String> {
    dirs::data_local_dir()
        .map(|directory| directory.join(APP_DIRECTORY).join(FILE_NAME))
        .ok_or_else(|| "Cannot determine the local application-data directory.".to_owned())
}

fn load_from(path: &Path) -> Result<Vec<PathBuf>, String> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data)
            .map_err(|error| format!("Cannot read {}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(format!("Cannot read {}: {error}", path.display())),
    }
}

fn save_to(path: &Path, paths: &[PathBuf]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("Projects path has no parent: {}", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Cannot create {}: {error}", parent.display()))?;

    let mut projects = paths.to_vec();
    projects.sort();
    let mut data = serde_json::to_vec(&projects)
        .map_err(|error| format!("Cannot encode projects: {error}"))?;
    data.push(b'\n');

    let (temporary, mut file) = create_temporary(path)?;
    let write_result = (|| -> Result<(), String> {
        file.write_all(&data)
            .and_then(|_| file.sync_all())
            .map_err(|error| format!("Cannot write {}: {error}", temporary.display()))?;
        drop(file);
        replace_file(&temporary, path)
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    write_result
}

fn create_temporary(path: &Path) -> Result<(PathBuf, File), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("Projects path has no parent: {}", path.display()))?;
    let name = path
        .file_name()
        .ok_or_else(|| format!("Projects path has no file name: {}", path.display()))?
        .to_string_lossy();
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("Cannot create a temporary projects path: {error}"))?
        .as_nanos();

    for _ in 0..16 {
        let counter = TEMPORARY_COUNTER.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(
            ".{name}.{}.{}.{counter}.tmp",
            std::process::id(),
            timestamp
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(file) => return Ok((temporary, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("Cannot create {}: {error}", temporary.display())),
        }
    }

    Err(format!(
        "Cannot create a unique temporary file for {}",
        path.display()
    ))
}

fn replace_file(temporary: &Path, path: &Path) -> Result<(), String> {
    fs::rename(temporary, path)
        .map_err(|error| format!("Cannot replace {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_path(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!(
                "antigravity-viewer-projects-{}-{name}",
                std::process::id()
            ))
            .join(FILE_NAME)
    }

    #[test]
    fn missing_file_is_empty() {
        let path = test_path("missing");
        let _ = fs::remove_dir_all(path.parent().unwrap());
        assert!(load_from(&path).unwrap().is_empty());
    }

    #[test]
    fn round_trip_preserves_full_paths_in_deterministic_order() {
        let path = test_path("round-trip");
        let parent = path.parent().unwrap();
        let _ = fs::remove_dir_all(parent);
        fs::create_dir_all(parent).unwrap();
        let unrelated = parent.join("other-data");
        fs::write(&unrelated, "keep").unwrap();
        let projects = vec![
            PathBuf::from("/workspace/zeta/project"),
            PathBuf::from("/workspace/alpha/project"),
        ];

        save_to(&path, &projects).unwrap();

        assert_eq!(
            load_from(&path).unwrap(),
            vec![
                PathBuf::from("/workspace/alpha/project"),
                PathBuf::from("/workspace/zeta/project"),
            ]
        );
        assert_eq!(fs::read_to_string(unrelated).unwrap(), "keep");
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn invalid_data_returns_an_error_without_replacing_it() {
        let path = test_path("invalid");
        let parent = path.parent().unwrap();
        let _ = fs::remove_dir_all(parent);
        fs::create_dir_all(parent).unwrap();
        fs::write(&path, "not json").unwrap();

        assert!(load_from(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "not json");
        fs::remove_dir_all(parent).unwrap();
    }
}
