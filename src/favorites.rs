use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const APP_DIRECTORY: &str = "antigravity-viewer";
const FILE_NAME: &str = "favorites.json";

/// Load the saved session IDs. A missing favorites file contains no IDs.
pub fn load() -> Result<HashSet<String>, String> {
    load_from(&storage_path()?)
}

/// Save session IDs without accessing Antigravity CLI data.
pub fn save(items: &HashSet<String>) -> Result<(), String> {
    save_to(&storage_path()?, items)
}

fn storage_path() -> Result<PathBuf, String> {
    dirs::data_local_dir()
        .map(|directory| directory.join(APP_DIRECTORY).join(FILE_NAME))
        .ok_or_else(|| "Cannot determine the local application-data directory.".to_owned())
}

fn load_from(path: &Path) -> Result<HashSet<String>, String> {
    match fs::read(path) {
        Ok(data) => serde_json::from_slice(&data)
            .map_err(|error| format!("Cannot read {}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(HashSet::new()),
        Err(error) => Err(format!("Cannot read {}: {error}", path.display())),
    }
}

fn save_to(path: &Path, items: &HashSet<String>) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("Favorites path has no parent: {}", path.display()))?;
    fs::create_dir_all(parent)
        .map_err(|error| format!("Cannot create {}: {error}", parent.display()))?;

    let mut ids: Vec<_> = items.iter().collect();
    ids.sort_unstable();
    let mut data =
        serde_json::to_vec(&ids).map_err(|error| format!("Cannot encode favorites: {error}"))?;
    data.push(b'\n');

    let temporary = temporary_path(path)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|error| format!("Cannot create {}: {error}", temporary.display()))?;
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

fn temporary_path(path: &Path) -> Result<PathBuf, String> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("Cannot create a temporary favorites path: {error}"))?
        .as_nanos();
    Ok(path.with_extension(format!("json.{}.{}.tmp", std::process::id(), nonce)))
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
                "antigravity-viewer-favorites-{}-{}",
                std::process::id(),
                name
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
    fn saves_and_replaces_only_the_favorites_file() {
        let path = test_path("round-trip");
        let parent = path.parent().unwrap();
        let _ = fs::remove_dir_all(parent);
        fs::create_dir_all(parent).unwrap();
        let unrelated = parent.join("other-data");
        fs::write(&unrelated, "keep").unwrap();

        save_to(
            &path,
            &HashSet::from(["first".to_owned(), "second".to_owned()]),
        )
        .unwrap();
        save_to(&path, &HashSet::from(["second".to_owned()])).unwrap();

        assert_eq!(
            load_from(&path).unwrap(),
            HashSet::from(["second".to_owned()])
        );
        assert_eq!(fs::read_to_string(unrelated).unwrap(), "keep");
        fs::remove_dir_all(parent).unwrap();
    }

    #[test]
    fn invalid_data_returns_an_error() {
        let path = test_path("invalid");
        let parent = path.parent().unwrap();
        let _ = fs::remove_dir_all(parent);
        fs::create_dir_all(parent).unwrap();
        fs::write(&path, "not json").unwrap();
        assert!(load_from(&path).is_err());
        fs::remove_dir_all(parent).unwrap();
    }
}
