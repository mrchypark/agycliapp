use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

type ResultList = Result<Vec<crate::data::Conversation>, String>;

pub struct Handle(Arc<Mutex<Child>>);
impl Drop for Handle {
    fn drop(&mut self) {
        if let Ok(mut child) = self.0.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

pub fn start() -> Result<(Handle, Receiver<ResultList>), String> {
    start_child(crate::acp::spawn_cli()?, REQUEST_TIMEOUT)
}

fn start_child(
    mut child: Child,
    timeout: Duration,
) -> Result<(Handle, Receiver<ResultList>), String> {
    let stdin = child.stdin.take().ok_or("CLI 입력을 열 수 없습니다")?;
    let stdout = child.stdout.take().ok_or("CLI 출력을 열 수 없습니다")?;
    let child = Arc::new(Mutex::new(child));
    let worker_child = child.clone();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let result = perform(stdin, stdout, timeout);
        if let Ok(mut child) = worker_child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = tx.send(result);
    });
    Ok((Handle(child), rx))
}

#[cfg(all(test, unix))]
fn list_child(child: Child, timeout: Duration) -> ResultList {
    let (_handle, rx) = start_child(child, timeout)?;
    rx.recv_timeout(timeout * 4)
        .map_err(|_| "ACP request timed out.".to_owned())?
}

fn perform(mut stdin: ChildStdin, stdout: ChildStdout, timeout: Duration) -> ResultList {
    let (tx, rx) = mpsc::channel::<Result<Value, String>>();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let message = line
                .map_err(|_| "Unable to read ACP output.".to_owned())
                .and_then(|line| {
                    serde_json::from_str(&line).map_err(|_| "Invalid ACP response.".to_owned())
                });
            if tx.send(message).is_err() {
                break;
            }
        }
    });
    send(
        &mut stdin,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"antigravity-viewer","version":env!("CARGO_PKG_VERSION")}}}),
    )?;
    let initialized = receive(&rx, 1, timeout)?;
    if initialized.get("error").is_some() {
        return Err("ACP initialization failed.".into());
    }
    if initialized["result"]["agentCapabilities"]["sessionCapabilities"]
        .get("list")
        .is_none_or(Value::is_null)
    {
        return Err("The ACP CLI does not support session listing.".into());
    }
    let mut sessions = Vec::new();
    let mut cursor: Option<String> = None;
    let mut seen = HashSet::new();
    let mut request_id = 2_u64;
    loop {
        let mut params = serde_json::Map::new();
        if let Some(cursor) = cursor.take() {
            params.insert("cursor".into(), json!(cursor));
        }
        send(
            &mut stdin,
            json!({"jsonrpc":"2.0","id":request_id,"method":"session/list","params":params}),
        )?;
        let response = receive(&rx, request_id, timeout)?;
        if response.get("error").is_some() {
            return Err("ACP session listing failed.".into());
        }
        let page = response["result"]["sessions"]
            .as_array()
            .ok_or("Invalid ACP session list.")?;
        for value in page {
            sessions.push(conversation(value).ok_or("Invalid ACP session entry.")?);
        }
        cursor = response["result"]
            .get("nextCursor")
            .and_then(Value::as_str)
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
        match &cursor {
            None => return Ok(sessions),
            Some(value) if !seen.insert(value.clone()) => {
                return Err("ACP session list repeated its cursor.".into());
            }
            _ => {}
        }
        request_id += 1;
    }
}

fn send(input: &mut ChildStdin, message: Value) -> Result<(), String> {
    serde_json::to_writer(&mut *input, &message).map_err(|_| "Unable to write ACP request.")?;
    input
        .write_all(b"\n")
        .and_then(|_| input.flush())
        .map_err(|_| "Unable to write ACP request.".into())
}

fn receive(
    rx: &Receiver<Result<Value, String>>,
    id: u64,
    timeout: Duration,
) -> Result<Value, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("ACP request timed out.".into());
        }
        match rx.recv_timeout(remaining) {
            Ok(Ok(message))
                if message.get("id").and_then(Value::as_u64) == Some(id)
                    && message.get("method").is_none() =>
            {
                return Ok(message);
            }
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(e),
            Err(mpsc::RecvTimeoutError::Timeout) => return Err("ACP request timed out.".into()),
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("ACP connection closed.".into());
            }
        }
    }
}

fn conversation(session: &Value) -> Option<crate::data::Conversation> {
    let id = session.get("sessionId")?.as_str()?.to_owned();
    Some(crate::data::Conversation {
        id,
        title: session
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.is_empty())
            .unwrap_or("제목 없는 대화")
            .to_owned(),
        modified: session
            .get("updatedAt")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        workspace: session
            .get("cwd")
            .and_then(Value::as_str)
            .filter(|cwd| !cwd.is_empty())
            .map(PathBuf::from),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn child(script: &str) -> Child {
        Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    }

    fn is_running(pid: u32) -> bool {
        Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }

    #[test]
    fn lists_all_pages_in_server_order() {
        let script = r#"
read -r line
case "$line" in *'"method":"initialize"'*) ;; *) exit 2;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"sessionCapabilities":{"list":{}}}}}'
read -r line
case "$line" in *'"method":"session/list"'*) ;; *) exit 3;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessions":[{"sessionId":"one","title":"First","updatedAt":"2026-01-01","cwd":"/tmp/one"},{"sessionId":"two","title":"","updatedAt":"2026-01-02"}],"nextCursor":"next"}}'
read -r line
case "$line" in *'"id":3'*'"cursor":"next"'*) ;; *) exit 4;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"sessions":[{"sessionId":"three","title":"Third","updatedAt":"2026-01-03","cwd":"/tmp/three"}]}}'
exec sleep 60
"#;
        let process = child(script);
        let pid = process.id();
        let sessions = list_child(process, Duration::from_secs(1)).unwrap();
        assert_eq!(
            sessions
                .iter()
                .map(|session| &session.id)
                .collect::<Vec<_>>(),
            ["one", "two", "three"]
        );
        assert_eq!(sessions[0].workspace, Some(PathBuf::from("/tmp/one")));
        assert_eq!(sessions[1].title, "제목 없는 대화");
        assert_eq!(sessions[2].modified, "2026-01-03");
        assert!(!is_running(pid));
    }

    #[test]
    fn rejects_missing_list_capability() {
        let script = r#"
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"sessionCapabilities":{}}}}'
exec sleep 60
"#;
        let process = child(script);
        let pid = process.id();
        assert_eq!(
            list_child(process, Duration::from_secs(1)).unwrap_err(),
            "The ACP CLI does not support session listing."
        );
        assert!(!is_running(pid));
    }

    #[test]
    fn times_out_when_acp_never_responds() {
        let process = child("read -r line; exec sleep 60");
        let pid = process.id();
        let result = list_child(process, Duration::from_millis(100));
        assert_eq!(result.unwrap_err(), "ACP request timed out.");
        assert!(!is_running(pid));
    }
}
