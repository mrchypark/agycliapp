use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, Command as Process, Stdio},
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
};

pub enum Command {
    Prompt(String),
    Permission {
        request_id: Value,
        option_id: String,
    },
    Cancel,
    Close,
    Shutdown,
}

pub enum Event {
    Ready,
    UserText(String),
    Text(String),
    Tool(ToolUpdate),
    Permission {
        request_id: Value,
        title: String,
        options: Vec<(String, String)>,
    },
    Finished(String),
    Closed,
    CloseUnsupported,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolUpdate {
    pub id: Option<String>,
    pub title: Option<String>,
    pub status: Option<String>,
    pub detail: String,
}

fn tool_update(update: &Value) -> Option<ToolUpdate> {
    let id = update.get("toolCallId")?.as_str()?.to_owned();
    let mut detail = String::new();
    for key in ["kind", "locations", "rawInput", "rawOutput", "content"] {
        if let Some(value) = update.get(key).filter(|v| !v.is_null()) {
            let rendered = serde_json::to_string_pretty(value).unwrap_or_default();
            detail.push_str(&format!("{key}:\n{rendered}\n"));
        }
    }
    // Bound displayed tool output while keeping valid UTF-8.
    if detail.chars().count() > 16_384 {
        detail = detail.chars().take(16_384).collect::<String>() + "\n… 출력이 잘렸습니다.";
    }
    Some(ToolUpdate {
        id: Some(id),
        title: update["title"].as_str().map(str::to_owned),
        status: update["status"].as_str().map(str::to_owned),
        detail,
    })
}

fn tool_content_chunk(update: &Value) -> Option<ToolUpdate> {
    let id = update.get("toolCallId")?.as_str()?.to_owned();
    let content = update.get("content").filter(|value| !value.is_null())?;
    let rendered = serde_json::to_string_pretty(content).unwrap_or_default();
    let mut detail = format!("content:\n{rendered}\n");
    // Bound each streamed event. The UI applies a separate total-call bound.
    if detail.chars().count() > 16_384 {
        detail = detail.chars().take(16_384).collect::<String>() + "\n… 출력이 잘렸습니다.";
    }
    Some(ToolUpdate {
        id: Some(id),
        title: None,
        status: None,
        detail,
    })
}

pub struct Handle {
    commands: Sender<Command>,
    child: Arc<Mutex<Child>>,
    done: Receiver<()>,
}

impl Handle {
    pub fn send(&self, command: Command) -> Result<(), mpsc::SendError<Command>> {
        self.commands.send(command)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if self.done.recv_timeout(Duration::from_millis(500)).is_err() {
            if let Ok(mut child) = self.child.lock() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

pub(crate) fn spawn_cli() -> Result<Child, String> {
    fn run(path: &std::ffi::OsStr) -> std::io::Result<Child> {
        Process::new(path)
            .args(["acp", "--disable-telemetry"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
    }
    let name = if cfg!(windows) { "agy.exe" } else { "agy" };
    match run(name.as_ref()) {
        Ok(child) => Ok(child),
        Err(first) => {
            let fallback = dirs::home_dir().map(|p| p.join(".local").join("bin").join(name));
            fallback
                .and_then(|p| run(p.as_os_str()).ok())
                .ok_or_else(|| format!("agy CLI를 시작하지 못했습니다: {first}"))
        }
    }
}

pub fn start(
    cwd: PathBuf,
    session_id: Option<String>,
) -> Result<(Handle, Receiver<Event>), String> {
    start_child(spawn_cli()?, cwd, session_id)
}

fn start_child(
    mut child: Child,
    cwd: PathBuf,
    session_id: Option<String>,
) -> Result<(Handle, Receiver<Event>), String> {
    let mut input = child.stdin.take().ok_or("CLI 입력을 열 수 없습니다")?;
    let output = child.stdout.take().ok_or("CLI 출력을 열 수 없습니다")?;
    let (commands, command_rx) = mpsc::channel();
    let (events, event_rx) = mpsc::channel();
    let (done_tx, done) = mpsc::channel();
    let child = Arc::new(Mutex::new(child));
    let worker_child = child.clone();
    let (incoming_tx, incoming) = mpsc::channel::<Result<Value, String>>();
    thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            let message = line.map_err(|e| e.to_string()).and_then(|s| {
                serde_json::from_str(&s).map_err(|e| format!("CLI 응답 형식 오류: {e}"))
            });
            if incoming_tx.send(message).is_err() {
                return;
            }
        }
    });
    thread::spawn(move || {
        let send = |input: &mut std::process::ChildStdin, message: Value| -> Result<(), String> {
            serde_json::to_writer(&mut *input, &message).map_err(|e| e.to_string())?;
            input
                .write_all(b"\n")
                .and_then(|_| input.flush())
                .map_err(|e| e.to_string())
        };
        let mut run = || -> Result<(), String> {
            send(
                &mut input,
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{},"clientInfo":{"name":"agycliapp","version":env!("CARGO_PKG_VERSION")}}}),
            )?;
            let mut session = session_id.clone();
            let mut ready = false;
            let mut loading = session_id.is_some();
            let mut next_id = 3u64;
            let mut prompt_id: Option<u64> = None;
            let mut permission: Option<(Value, Vec<String>)> = None;
            let startup_deadline = Instant::now() + Duration::from_secs(30);
            let mut cancel_deadline: Option<Instant> = None;
            let mut close_supported = false;
            let mut close_id: Option<u64> = None;
            loop {
                if !ready && Instant::now() >= startup_deadline {
                    return Err("CLI 대화를 여는 데 시간이 초과되었습니다".into());
                }
                if cancel_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                    return Err("중지 응답이 없어 CLI 연결을 종료했습니다".into());
                }
                loop {
                    match command_rx.try_recv() {
                        Ok(Command::Shutdown) | Err(mpsc::TryRecvError::Disconnected) => {
                            if let Some((id, _)) = permission.take() {
                                let _ = send(
                                    &mut input,
                                    json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}}),
                                );
                            }
                            if prompt_id.is_some() {
                                if let Some(id) = &session {
                                    let _ = send(
                                        &mut input,
                                        json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":id}}),
                                    );
                                }
                            }
                            return Ok(());
                        }
                        Err(mpsc::TryRecvError::Empty) => break,
                        Ok(Command::Prompt(text)) if ready && prompt_id.is_none() => {
                            let id = next_id;
                            next_id += 1;
                            prompt_id = Some(id);
                            send(
                                &mut input,
                                json!({"jsonrpc":"2.0","id":id,"method":"session/prompt","params":{"sessionId":session,"prompt":[{"type":"text","text":text}]}}),
                            )?;
                        }
                        Ok(Command::Permission {
                            request_id,
                            option_id,
                        }) => {
                            if let Some((id, options)) = &permission {
                                if *id == request_id && options.contains(&option_id) {
                                    send(
                                        &mut input,
                                        json!({"jsonrpc":"2.0","id":request_id,"result":{"outcome":{"outcome":"selected","optionId":option_id}}}),
                                    )?;
                                    permission = None;
                                }
                            }
                        }
                        Ok(Command::Cancel) => {
                            if let Some((id, _)) = permission.take() {
                                send(
                                    &mut input,
                                    json!({"jsonrpc":"2.0","id":id,"result":{"outcome":{"outcome":"cancelled"}}}),
                                )?;
                            }
                            if let Some(id) = &session {
                                send(
                                    &mut input,
                                    json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":id}}),
                                )?;
                                if prompt_id.is_some() {
                                    cancel_deadline =
                                        Some(Instant::now() + Duration::from_secs(10));
                                }
                            }
                        }
                        Ok(Command::Close) if ready && prompt_id.is_none() => {
                            if !close_supported {
                                let _ = events.send(Event::CloseUnsupported);
                            } else if let Some(id) = &session {
                                let request = next_id;
                                next_id += 1;
                                close_id = Some(request);
                                send(
                                    &mut input,
                                    json!({"jsonrpc":"2.0","id":request,"method":"session/close","params":{"sessionId":id}}),
                                )?;
                                cancel_deadline = Some(Instant::now() + Duration::from_secs(10));
                            }
                        }
                        Ok(Command::Close) => {
                            let _ = events.send(Event::CloseUnsupported);
                        }
                        Ok(Command::Prompt(_)) => {
                            let _ = events.send(Event::Error("대화가 준비되지 않았습니다".into()));
                        }
                    }
                }
                let message = match incoming.recv_timeout(Duration::from_millis(50)) {
                    Ok(message) => message?,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err("CLI 연결이 종료되었습니다".into());
                    }
                };
                if let Some(method) = message.get("method").and_then(Value::as_str) {
                    let params = &message["params"];
                    match method {
                        "session/update" => {
                            let update = &params["update"];
                            match update["sessionUpdate"].as_str().unwrap_or("") {
                                "agent_message_chunk" => {
                                    if let Some(t) = update["content"]["text"].as_str() {
                                        let _ = events.send(Event::Text(t.to_owned()));
                                    }
                                }
                                "user_message_chunk" if loading => {
                                    if let Some(t) = update["content"]["text"].as_str() {
                                        let _ = events.send(Event::UserText(t.to_owned()));
                                    }
                                }
                                "tool_call" | "tool_call_update" => {
                                    if let Some(update) = tool_update(update) {
                                        let _ = events.send(Event::Tool(update));
                                    }
                                }
                                "tool_call_content_chunk" => {
                                    if let Some(update) = tool_content_chunk(update) {
                                        let _ = events.send(Event::Tool(update));
                                    }
                                }
                                _ => {}
                            }
                        }
                        "session/request_permission" => {
                            let id = message
                                .get("id")
                                .cloned()
                                .ok_or("권한 요청 ID가 없습니다")?;
                            let options: Vec<(String, String)> = params["options"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|o| {
                                    Some((
                                        o["optionId"].as_str()?.to_owned(),
                                        o["name"].as_str()?.to_owned(),
                                    ))
                                })
                                .collect();
                            if options.is_empty() || permission.is_some() {
                                return Err("권한 요청을 처리할 수 없습니다".into());
                            }
                            permission =
                                Some((id.clone(), options.iter().map(|x| x.0.clone()).collect()));
                            let mut title = params["toolCall"]["title"]
                                .as_str()
                                .unwrap_or("도구 실행 권한")
                                .to_owned();
                            if !params["toolCall"].is_null() {
                                let detail = serde_json::to_string_pretty(&params["toolCall"])
                                    .unwrap_or_default();
                                title.push_str("\n\n");
                                title.push_str(&detail);
                            }
                            let _ = events.send(Event::Permission {
                                request_id: id,
                                title,
                                options,
                            });
                        }
                        _ => {
                            if let Some(id) = message.get("id") {
                                send(
                                    &mut input,
                                    json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Unsupported client method"}}),
                                )?;
                            }
                        }
                    }
                    continue;
                }
                let id = message.get("id").and_then(Value::as_u64);
                if let Some(error) = message.get("error") {
                    if close_id.is_some()
                        && id == close_id
                        && error["code"].as_i64() == Some(-32002)
                    {
                        let _ = events.send(Event::Closed);
                        return Ok(());
                    }
                    return Err(format!(
                        "CLI 요청 실패: {}",
                        error["message"].as_str().unwrap_or("알 수 없는 오류")
                    ));
                }
                match id {
                    Some(1) => {
                        close_supported =
                            message["result"]["agentCapabilities"]["sessionCapabilities"]
                                .get("close")
                                .is_some_and(|value| !value.is_null());
                        if session.is_some()
                            && message["result"]["agentCapabilities"]["loadSession"] != true
                        {
                            return Err("이 CLI는 이전 대화 불러오기를 지원하지 않습니다".into());
                        }
                        let mut params = json!({"cwd":cwd,"mcpServers":[]});
                        let method = if let Some(id) = &session {
                            params["sessionId"] = json!(id);
                            "session/load"
                        } else {
                            "session/new"
                        };
                        send(
                            &mut input,
                            json!({"jsonrpc":"2.0","id":2,"method":method,"params":params}),
                        )?;
                    }
                    Some(2) => {
                        if session.is_none() {
                            session = message["result"]["sessionId"].as_str().map(str::to_owned);
                        }
                        if session.is_none() {
                            return Err("CLI에서 대화 ID를 받지 못했습니다".into());
                        }
                        loading = false;
                        ready = true;
                        let _ = events.send(Event::Ready);
                    }
                    Some(id) if prompt_id == Some(id) => {
                        prompt_id = None;
                        cancel_deadline = None;
                        permission = None;
                        let reason = message["result"]["stopReason"]
                            .as_str()
                            .unwrap_or("완료")
                            .to_owned();
                        let _ = events.send(Event::Finished(reason));
                    }
                    Some(id) if close_id == Some(id) => {
                        let _ = events.send(Event::Closed);
                        return Ok(());
                    }
                    _ => {}
                }
            }
        };
        if let Err(e) = run() {
            let _ = events.send(Event::Error(e));
        }
        if let Ok(mut child) = worker_child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = done_tx.send(());
    });
    Ok((
        Handle {
            commands,
            child,
            done,
        },
        event_rx,
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn parses_tool_lifecycle_updates_by_tool_call_id() {
        let started = tool_update(&json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "call-1",
            "title": "Read settings",
            "status": "in_progress",
            "rawInput": {"path": "settings.json"}
        }))
        .unwrap();
        assert_eq!(started.id.as_deref(), Some("call-1"));
        assert_eq!(started.title.as_deref(), Some("Read settings"));
        assert_eq!(started.status.as_deref(), Some("in_progress"));
        assert!(started.detail.contains("rawInput:"));
        assert!(started.detail.contains("settings.json"));

        let completed = tool_update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "call-1",
            "status": "completed",
            "rawOutput": {"bytes": 42},
            "content": [{"type": "text", "text": "Read 42 bytes"}]
        }))
        .unwrap();
        assert_eq!(completed.id, started.id);
        assert_eq!(completed.title, None);
        assert_eq!(completed.status.as_deref(), Some("completed"));
        assert!(completed.detail.contains("rawOutput:"));
        assert!(completed.detail.contains("content:"));
    }

    #[test]
    fn parses_streamed_tool_content_without_a_title_or_status() {
        let chunk = tool_content_chunk(&json!({
            "sessionUpdate": "tool_call_content_chunk",
            "toolCallId": "call-2",
            "content": {
                "type": "content",
                "content": {"type": "text", "text": "partial result"}
            }
        }))
        .unwrap();
        assert_eq!(chunk.id.as_deref(), Some("call-2"));
        assert_eq!(chunk.title, None);
        assert_eq!(chunk.status, None);
        assert!(chunk.detail.contains("partial result"));
        assert!(tool_update(&json!({"sessionUpdate": "tool_call_update"})).is_none());
        assert!(tool_content_chunk(&json!({"toolCallId": "call-2"})).is_none());
    }

    #[test]
    fn bounds_large_tool_output_at_a_utf8_boundary() {
        let update = tool_update(&json!({
            "toolCallId": "call-3",
            "rawOutput": "가".repeat(20_000)
        }))
        .unwrap();
        assert!(update.detail.ends_with("… 출력이 잘렸습니다."));
        assert!(update.detail.chars().count() <= 16_384 + "\n… 출력이 잘렸습니다.".chars().count());
    }

    #[test]
    fn captures_tool_identity_status_and_details() {
        let event = tool_update(
            &json!({"toolCallId":"call-1","title":"Read file","status":"in_progress","rawInput":{"path":"sample.rs"},"content":[{"type":"content","content":{"type":"text","text":"sample output"}}]}),
        )
        .unwrap();
        assert_eq!(event.id.as_deref(), Some("call-1"));
        assert_eq!(event.title.as_deref(), Some("Read file"));
        assert_eq!(event.status.as_deref(), Some("in_progress"));
        assert!(event.detail.contains("sample.rs"));
        assert!(event.detail.contains("sample output"));
        let update = tool_update(&json!({"toolCallId":"call-1","status":"completed"})).unwrap();
        assert!(update.title.is_none());
        assert!(update.detail.is_empty());
    }

    #[test]
    fn prompts_stream_and_waits_for_explicit_permission() {
        let script = r#"
read -r line
case "$line" in *'"method":"initialize"'*) ;; *) exit 2;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
read -r line
case "$line" in *'"method":"session/new"'*) ;; *) exit 3;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"test-session"}}'
read -r line
case "$line" in *'"method":"session/prompt"'*) ;; *) exit 4;; esac
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hello"}}}}'
printf '%s\n' '{"jsonrpc":"2.0","id":9,"method":"session/request_permission","params":{"toolCall":{"title":"Run test"},"options":[{"optionId":"no","name":"Deny"},{"optionId":"yes","name":"Allow"}]}}'
read -r line
case "$line" in *'"optionId":"no"'*) ;; *) exit 5;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}'
read -r line
"#;
        let child = Process::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (commands, events) = start_child(child, PathBuf::from("/tmp"), None).unwrap();
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Ready
        ));
        commands.send(Command::Prompt("test".into())).unwrap();
        assert!(
            matches!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Text(text) if text == "hello")
        );
        let id = match events.recv_timeout(Duration::from_secs(5)).unwrap() {
            Event::Permission {
                request_id,
                options,
                ..
            } => {
                assert_eq!(options.len(), 2);
                request_id
            }
            _ => panic!("expected permission request"),
        };
        assert!(events.recv_timeout(Duration::from_millis(150)).is_err());
        commands
            .send(Command::Permission {
                request_id: id,
                option_id: "no".into(),
            })
            .unwrap();
        assert!(
            matches!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Finished(reason) if reason == "end_turn")
        );
        commands.send(Command::Shutdown).unwrap();
    }

    #[test]
    fn loads_history_and_cancels_a_pending_permission() {
        let script = r#"
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
read -r line
case "$line" in *'"method":"session/load"'*'"sessionId":"old"'*) ;; *) exit 3;; esac
printf '%s\n' '{"jsonrpc":"2.0","method":"session/update","params":{"update":{"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"past"}}}}'
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{}}'
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":9,"method":"session/request_permission","params":{"toolCall":{"title":"Run"},"options":[{"optionId":"yes","name":"Allow"}]}}'
read -r line
case "$line" in *'"outcome":"cancelled"'*) ;; *) exit 5;; esac
read -r line
case "$line" in *'"method":"session/cancel"'*) ;; *) exit 6;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{"stopReason":"cancelled"}}'
read -r line
"#;
        let child = Process::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (commands, events) =
            start_child(child, PathBuf::from("/tmp"), Some("old".into())).unwrap();
        assert!(
            matches!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::UserText(text) if text == "past")
        );
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Ready
        ));
        commands.send(Command::Prompt("test".into())).unwrap();
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Permission { .. }
        ));
        commands.send(Command::Cancel).unwrap();
        assert!(
            matches!(events.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Finished(reason) if reason == "cancelled")
        );
        commands.send(Command::Shutdown).unwrap();
    }

    #[test]
    fn dropping_handle_stops_the_child() {
        let child = Process::new("/bin/sh")
            .args(["-c", "exec sleep 60"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let (handle, _events) = start_child(child, PathBuf::from("/tmp"), None).unwrap();
        drop(handle);
        let alive = Process::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(!alive.success());
    }

    #[test]
    fn closes_supported_session_after_server_acknowledges() {
        let script = r#"
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{"sessionCapabilities":{"close":{}}}}}'
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"test-session"}}'
read -r line
case "$line" in *'"method":"session/close"'*'"sessionId":"test-session"'*) ;; *) exit 3;; esac
printf '%s\n' '{"jsonrpc":"2.0","id":3,"result":{}}'
"#;
        let child = Process::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (commands, events) = start_child(child, PathBuf::from("/tmp"), None).unwrap();
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Ready
        ));
        commands.send(Command::Close).unwrap();
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Closed
        ));
    }

    #[test]
    fn does_not_close_without_advertised_capability() {
        let script = r#"
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"agentCapabilities":{}}}'
read -r line
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"test-session"}}'
read -r line
exit 3
"#;
        let child = Process::new("/bin/sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (commands, events) = start_child(child, PathBuf::from("/tmp"), None).unwrap();
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::Ready
        ));
        commands.send(Command::Close).unwrap();
        assert!(matches!(
            events.recv_timeout(Duration::from_secs(5)).unwrap(),
            Event::CloseUnsupported
        ));
    }
}
