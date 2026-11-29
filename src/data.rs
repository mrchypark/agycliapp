use std::{
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub modified: String,
}

pub fn root() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_default()
        .join(".gemini/antigravity-cli")
}

pub fn conversations(root: &Path) -> Result<Vec<Conversation>, String> {
    let path = root.join("cache/conversation_metadata.json");
    let bytes = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let entries = json
        .get("conversations")
        .and_then(|v| v.as_object())
        .ok_or("대화 목록 형식을 읽을 수 없습니다")?;
    let mut items: Vec<_> = entries
        .iter()
        .filter(|(_, v)| {
            !v.get("is_internal")
                .and_then(|x| x.as_bool())
                .unwrap_or(false)
        })
        .map(|(id, v)| Conversation {
            id: id.clone(),
            title: v
                .get("summary")
                .and_then(|x| x.get("Title"))
                .and_then(|x| x.as_str())
                .filter(|x| !x.is_empty())
                .unwrap_or("제목 없는 대화")
                .to_owned(),
            modified: v
                .get("last_modified_time")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_owned(),
        })
        .collect();
    items.sort_by(|a, b| b.modified.cmp(&a.modified));
    Ok(items)
}

pub fn logs(root: &Path) -> Result<Vec<PathBuf>, String> {
    let dir = root.join("log");
    let mut items: Vec<_> = fs::read_dir(&dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "log"))
        .collect();
    items.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    items.truncate(200);
    Ok(items)
}

pub fn log_tail(path: &Path) -> Result<String, String> {
    const LIMIT: u64 = 128 * 1024;
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let size = file.metadata().map_err(|e| e.to_string())?.len();
    file.seek(SeekFrom::Start(size.saturating_sub(LIMIT)))
        .map_err(|e| e.to_string())?;
    let mut data = Vec::new();
    file.read_to_end(&mut data).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&data).into_owned())
}

pub fn cli_running() -> bool {
    let mut system = sysinfo::System::new();
    system.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    system.processes().values().any(|p| {
        let name = p.name().to_string_lossy();
        name == "agy"
            || name.eq_ignore_ascii_case("agy.exe")
            || name == "antigravity-cli"
            || name.eq_ignore_ascii_case("antigravity-cli.exe")
    })
}

fn indexed_messages(role: &str, text: &str, offsets: &[u8]) -> Option<Vec<(i64, String, String)>> {
    let points: Vec<(i64, usize)> = serde_json::from_slice(offsets).ok()?;
    if points.is_empty() && !text.trim().is_empty() {
        return None;
    }
    if points.first().is_some_and(|p| p.1 != 0) {
        return None;
    }
    let mut messages = Vec::new();
    for (i, &(step, start)) in points.iter().enumerate() {
        let end = points.get(i + 1).map_or(text.len(), |p| p.1);
        let slice = text.get(start..end)?.trim();
        if !slice.is_empty() {
            messages.push((step, role.to_owned(), slice.to_owned()));
        }
    }
    Some(messages)
}

pub fn transcript(root: &Path, id: &str) -> Result<Vec<(String, String)>, String> {
    let db = root.join("conversation_summaries.db");
    let connection = rusqlite::Connection::open_with_flags(
        db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| e.to_string())?;
    let mut stmt = connection.prepare("SELECT user_body, agent_body, user_step_byte_offsets, agent_step_byte_offsets FROM conversations_fts WHERE conversation_id = ?1 ORDER BY CAST(chunk_index AS INTEGER)").map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([id], |row| {
            Ok((
                row.get::<_, Option<String>>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<Vec<u8>>>(2)?,
                row.get::<_, Option<Vec<u8>>>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut result = Vec::new();
    for row in rows {
        let (user, agent, user_offsets, agent_offsets) = row.map_err(|e| e.to_string())?;
        let user = user.unwrap_or_default();
        let agent = agent.unwrap_or_default();
        match (
            indexed_messages("사용자", &user, user_offsets.as_deref().unwrap_or(b"[]")),
            indexed_messages(
                "에이전트",
                &agent,
                agent_offsets.as_deref().unwrap_or(b"[]"),
            ),
        ) {
            (Some(mut a), Some(b)) if !a.iter().any(|x| b.iter().any(|y| x.0 == y.0)) => {
                a.extend(b);
                a.sort_by_key(|entry| entry.0);
                result.extend(a.into_iter().map(|(_, role, text)| (role, text)));
            }
            _ => {
                for (role, text) in [
                    ("사용자 · 순서 미확인", user),
                    ("에이전트 · 순서 미확인", agent),
                ] {
                    if !text.trim().is_empty() {
                        result.push((role.to_owned(), text));
                    }
                }
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn missing_sources_report_error() {
        let p = Path::new("/path-that-does-not-exist-antigravity-viewer");
        assert!(conversations(p).is_err());
        assert!(logs(p).is_err());
        assert!(transcript(p, "x").is_err());
    }
    #[test]
    fn reads_indexed_conversation_in_chunk_order() {
        let root = std::env::temp_dir().join(format!("agy-viewer-test-{}", std::process::id()));
        fs::create_dir_all(root.join("cache")).unwrap();
        fs::write(root.join("cache/conversation_metadata.json"), r#"{"conversations":{"abc":{"summary":{"Title":"Hello"},"last_modified_time":"2026-01-01"}}}"#).unwrap();
        let db = rusqlite::Connection::open(root.join("conversation_summaries.db")).unwrap();
        db.execute_batch("CREATE TABLE conversations_fts(conversation_id TEXT, chunk_index INTEGER, user_body TEXT, agent_body TEXT, user_step_byte_offsets BLOB, agent_step_byte_offsets BLOB); INSERT INTO conversations_fts VALUES ('abc', 1, 'second', '', CAST('[[3,0]]' AS BLOB), CAST('[]' AS BLOB)); INSERT INTO conversations_fts VALUES ('abc', 0, 'firstlast', 'reply', CAST('[[0,0],[2,5]]' AS BLOB), CAST('[[1,0]]' AS BLOB));").unwrap();
        assert_eq!(conversations(&root).unwrap()[0].title, "Hello");
        assert_eq!(
            transcript(&root, "abc").unwrap(),
            vec![
                ("사용자".into(), "first".into()),
                ("에이전트".into(), "reply".into()),
                ("사용자".into(), "last".into()),
                ("사용자".into(), "second".into())
            ]
        );
        drop(db);
        fs::remove_dir_all(root).unwrap();
    }
}
