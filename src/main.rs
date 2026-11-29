mod acp;
mod activity;
mod data;
mod delete;
mod favorites;
mod projects;
mod session_list;
use ely_core::{
    buttons::{Button, ButtonVariant},
    data_display::{Badge, Tone},
    forms::{Input, InputEvent, PathInput, TextInput},
    overlays::{ConfirmDialog, Popover},
    primitives::{FocusScope, IconName},
    theme::{ControlSize, Mode, Theme},
};
use gpui::{
    App, Bounds, Context, Entity, FocusHandle, PathPromptOptions, ScrollHandle, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use std::sync::mpsc::Receiver;
use std::time::Duration;
use std::{collections::HashSet, path::PathBuf};

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Conversations,
    Live,
}
#[derive(Clone)]
struct DeleteCandidate {
    id: String,
    title: String,
    cli: PathBuf,
}
fn turn_previews(messages: &[(String, String)]) -> Vec<(usize, String)> {
    messages
        .iter()
        .filter(|(role, _)| role != "작업")
        .enumerate()
        .filter(|(_, (role, _))| role == "사용자")
        .map(|(index, (_, text))| {
            (
                index,
                text.lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or("빈 메시지")
                    .chars()
                    .take(60)
                    .collect(),
            )
        })
        .collect()
}
struct Viewer {
    root: PathBuf,
    conversations: Vec<data::Conversation>,
    registered_projects: Vec<PathBuf>,
    projects_ready: bool,
    projects_error: Option<String>,
    collapsed_projects: HashSet<String>,
    favorites: HashSet<String>,
    favorites_ready: bool,
    favorites_only: bool,
    favorites_error: Option<String>,
    list_handle: Option<session_list::Handle>,
    list_events: Option<Receiver<Result<Vec<data::Conversation>, String>>>,
    list_source: String,
    delete_handle: Option<delete::Handle>,
    delete_events: Option<Receiver<Result<delete::CommandReport, delete::DeleteError>>>,
    delete_pending: Option<(DeleteCandidate, bool)>,
    delete_prompt: Option<DeleteCandidate>,
    delete_verify: Option<String>,
    delete_notice: Option<String>,
    logs: Vec<PathBuf>,
    show_logs: bool,
    selected_log: Option<usize>,
    log_content: String,
    log_query: Entity<TextInput>,
    log_filter: String,
    tab: Tab,
    selected: usize,
    content: Vec<(String, String)>,
    history_handle: Option<acp::Handle>,
    history_events: Option<Receiver<acp::Event>>,
    history_buffer: Vec<(String, String)>,
    history_activity: Vec<activity::Activity>,
    live_activity: Vec<activity::Activity>,
    selected_activity: Option<usize>,
    history_source: String,
    status: String,
    error: Option<String>,
    focus: FocusHandle,
    query: Entity<TextInput>,
    filter: String,
    search_matches: HashSet<String>,
    search_error: Option<String>,
    workspace: Entity<TextInput>,
    prompt: Entity<TextInput>,
    command: Option<acp::Handle>,
    events: Option<Receiver<acp::Event>>,
    live_content: Vec<(String, String)>,
    live_scroll: ScrollHandle,
    live_status: String,
    ready: bool,
    busy: bool,
    refresh_after_first_turn: bool,
    permission: Option<(serde_json::Value, String, Vec<(String, String)>)>,
    resume_id: Option<String>,
}
impl Viewer {
    fn add_project(&mut self, path: PathBuf) {
        if !self.projects_ready || !path.is_absolute() || !path.is_dir() {
            return;
        }
        if path.to_str().is_none() {
            self.projects_error = Some("이름을 표시할 수 없는 폴더는 추가할 수 없습니다.".into());
            return;
        }
        let mut next = match projects::load() {
            Ok(items) => items,
            Err(error) => {
                self.projects_error = Some(format!("프로젝트를 불러오지 못했습니다: {error}"));
                return;
            }
        };
        if !next.contains(&path) {
            next.push(path.clone());
        }
        match projects::save(&next) {
            Ok(()) => {
                self.registered_projects = next;
                self.collapsed_projects
                    .remove(&path.to_string_lossy().into_owned());
                self.projects_error = None;
            }
            Err(error) => {
                self.projects_error = Some(format!("프로젝트를 저장하지 못했습니다: {error}"))
            }
        }
    }
    fn unregister_project(&mut self, path: &std::path::Path) {
        if !self.projects_ready {
            return;
        }
        let mut next = match projects::load() {
            Ok(items) => items,
            Err(error) => {
                self.projects_error = Some(format!("프로젝트를 불러오지 못했습니다: {error}"));
                return;
            }
        };
        next.retain(|item| item != path);
        match projects::save(&next) {
            Ok(()) => {
                self.registered_projects = next;
                self.projects_error = None;
            }
            Err(error) => {
                self.projects_error = Some(format!("프로젝트를 저장하지 못했습니다: {error}"))
            }
        }
    }
    fn toggle_favorite(&mut self, id: &str) {
        if !self.favorites_ready {
            return;
        }
        let mut next = match favorites::load() {
            Ok(items) => items,
            Err(error) => {
                self.favorites_error = Some(format!("즐겨찾기를 불러오지 못했습니다: {error}"));
                return;
            }
        };
        if self.favorites.contains(id) {
            next.remove(id);
        } else {
            next.insert(id.to_owned());
        }
        match favorites::save(&next) {
            Ok(()) => {
                self.favorites = next;
                self.favorites_error = None;
            }
            Err(error) => {
                self.favorites_error = Some(format!("즐겨찾기를 저장하지 못했습니다: {error}"))
            }
        }
    }
    fn preview_delete(&mut self) {
        if self.command.is_some() || self.busy || self.delete_handle.is_some() {
            return;
        }
        let Some(item) = self.conversations.get(self.selected).cloned() else {
            return;
        };
        self.history_events = None;
        self.history_handle.take();
        let cli = match delete::locate_cli() {
            Ok(cli) => cli,
            Err(e) => {
                self.delete_notice = Some(format!("삭제 확인 실패: {e}"));
                return;
            }
        };
        let candidate = DeleteCandidate {
            id: item.id,
            title: item.title,
            cli,
        };
        match delete::start_preview(&candidate.cli, &candidate.id) {
            Ok((handle, events)) => {
                self.delete_handle = Some(handle);
                self.delete_events = Some(events);
                self.delete_pending = Some((candidate, false));
                self.delete_notice = Some("삭제 대상을 확인하는 중입니다.".into());
            }
            Err(e) => self.delete_notice = Some(format!("삭제 확인 실패: {e}")),
        }
    }
    fn execute_delete(&mut self, candidate: DeleteCandidate) {
        if self.command.is_some() || self.busy || self.delete_handle.is_some() {
            return;
        }
        match delete::start_delete(&candidate.cli, &candidate.id, true) {
            Ok((handle, events)) => {
                self.delete_handle = Some(handle);
                self.delete_events = Some(events);
                self.delete_pending = Some((candidate, true));
                self.delete_notice = Some("세션을 삭제하는 중입니다.".into());
            }
            Err(e) => self.delete_notice = Some(format!("삭제 실패: {e}")),
        }
    }
    fn search(&mut self, query: String) {
        self.filter = query.trim().to_owned();
        if !self.filter.is_empty() {
            self.collapsed_projects.clear();
        }
        match data::search_conversations(&self.root, &self.filter) {
            Ok(matches) => {
                self.search_matches = matches;
                self.search_error = None;
            }
            Err(e) => {
                self.search_matches.clear();
                self.search_error = Some(format!("대화 내용 검색 실패: {e}"));
            }
        }
    }
    fn prepare_live(&mut self, resume_id: Option<String>) {
        self.history_events = None;
        self.history_handle.take();
        self.history_buffer.clear();
        self.live_activity.clear();
        self.selected_activity = None;
        if let Some(tx) = self.command.take() {
            let _ = tx.send(acp::Command::Shutdown);
        }
        self.events = None;
        self.ready = false;
        self.busy = false;
        self.refresh_after_first_turn = false;
        self.permission = None;
        self.live_content.clear();
        self.live_status = "작업 폴더를 선택하세요".into();
        self.resume_id = resume_id;
        self.tab = Tab::Live;
    }
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (registered_projects, projects_ready, projects_error) = match projects::load() {
            Ok(items) => (items, true, None),
            Err(error) => (
                Vec::new(),
                false,
                Some(format!("프로젝트를 불러오지 못했습니다: {error}")),
            ),
        };
        let (favorites, favorites_ready, favorites_error) = match favorites::load() {
            Ok(items) => (items, true, None),
            Err(error) => (
                HashSet::new(),
                false,
                Some(format!("즐겨찾기를 불러오지 못했습니다: {error}")),
            ),
        };
        let mut v = Self {
            root: data::root(),
            conversations: vec![],
            registered_projects,
            projects_ready,
            projects_error,
            collapsed_projects: HashSet::new(),
            favorites,
            favorites_ready,
            favorites_only: false,
            favorites_error,
            list_handle: None,
            list_events: None,
            list_source: "세션 목록 불러오는 중".into(),
            delete_handle: None,
            delete_events: None,
            delete_pending: None,
            delete_prompt: None,
            delete_verify: None,
            delete_notice: None,
            logs: vec![],
            show_logs: false,
            selected_log: None,
            log_content: String::new(),
            log_query: cx.new(|cx| TextInput::new(window, cx).placeholder("로그 파일명 검색")),
            log_filter: String::new(),
            tab: Tab::Conversations,
            selected: 0,
            content: vec![],
            history_handle: None,
            history_events: None,
            history_buffer: vec![],
            history_activity: vec![],
            live_activity: vec![],
            selected_activity: None,
            history_source: String::new(),
            status: String::new(),
            error: None,
            focus: cx.focus_handle(),
            query: cx.new(|cx| TextInput::new(window, cx).placeholder("제목 또는 대화 내용 검색")),
            filter: String::new(),
            search_matches: HashSet::new(),
            search_error: None,
            workspace: cx
                .new(|cx| TextInput::new(window, cx).placeholder("작업 폴더를 선택하세요")),
            prompt: cx.new(|cx| {
                TextInput::new(window, cx)
                    .multi_line(2, 6)
                    .placeholder("메시지 입력")
            }),
            command: None,
            events: None,
            live_content: vec![],
            live_scroll: ScrollHandle::new(),
            live_status: "새 대화를 시작하세요".into(),
            ready: false,
            busy: false,
            refresh_after_first_turn: false,
            permission: None,
            resume_id: None,
        };
        v.refresh();
        cx.subscribe(&v.query, |v, input, event: &InputEvent, cx| {
            if *event == InputEvent::Submit {
                let query = input.read(cx).text().to_owned();
                v.search(query);
                cx.notify();
            }
        })
        .detach();
        cx.spawn(async move |viewer, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                if viewer
                    .update(cx, |v, cx| {
                        if v.poll() {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        v
    }
    fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(result) = self
            .delete_events
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            changed = true;
            self.delete_events = None;
            self.delete_handle.take();
            if let Some((candidate, executing)) = self.delete_pending.take() {
                match result {
                    Ok(report) if !executing && delete::preview_matches(&report, &candidate.id) => {
                        self.delete_prompt = Some(candidate);
                        self.delete_notice = None;
                    }
                    Ok(_) if !executing => {
                        self.delete_notice =
                            Some("삭제 대상이 정확히 한 건인지 확인하지 못했습니다.".into())
                    }
                    Ok(_) => {
                        self.delete_verify = Some(candidate.id);
                        self.delete_notice = Some("삭제 후 세션 목록을 확인하는 중입니다.".into());
                        self.refresh();
                    }
                    Err(e) => self.delete_notice = Some(format!("세션 삭제 실패: {e}")),
                }
            }
        }
        if let Some(result) = self.list_events.as_ref().and_then(|rx| rx.try_recv().ok()) {
            changed = true;
            self.list_events = None;
            self.list_handle.take();
            let selected_id = self.conversations.get(self.selected).map(|c| c.id.clone());
            match result {
                Ok(items) => {
                    if let Some(id) = self.delete_verify.take() {
                        self.delete_notice =
                            Some(if items.iter().any(|c| c.id.eq_ignore_ascii_case(&id)) {
                                "삭제 명령은 완료됐지만 세션이 여전히 목록에 있습니다.".into()
                            } else {
                                "세션을 삭제했습니다.".into()
                            });
                    }
                    self.conversations = items;
                    self.list_source = "CLI 세션 목록".into();
                }
                Err(e) => {
                    if self.delete_verify.take().is_some() {
                        self.delete_notice =
                            Some("삭제 명령은 완료됐지만 CLI 목록을 확인하지 못했습니다.".into());
                    }
                    self.list_source = format!("CLI 목록 실패: {e}. 로컬 목록을 표시합니다.");
                    match data::conversations(&self.root) {
                        Ok(items) => self.conversations = items,
                        Err(error) => {
                            self.conversations.clear();
                            self.error = Some(error);
                        }
                    }
                }
            }
            self.selected = selected_id
                .and_then(|id| self.conversations.iter().position(|c| c.id == id))
                .unwrap_or(0);
            if self.tab == Tab::Conversations {
                self.load();
            }
        }
        while let Some(event) = self
            .history_events
            .as_ref()
            .and_then(|rx| rx.try_recv().ok())
        {
            changed = true;
            let is_user = matches!(&event, acp::Event::UserText(_));
            match event {
                acp::Event::UserText(text) | acp::Event::Text(text) => {
                    let role = if is_user { "사용자" } else { "에이전트" };
                    if let Some((_, last)) =
                        self.history_buffer.last_mut().filter(|(r, _)| r == role)
                    {
                        last.push_str(&text);
                    } else {
                        self.history_buffer.push((role.into(), text));
                    }
                }
                acp::Event::Tool(update) => activity::record(&mut self.history_activity, update),
                acp::Event::Ready => {
                    self.content = std::mem::take(&mut self.history_buffer);
                    if self.content.is_empty() {
                        self.content
                            .push(("안내".into(), "이 세션에 표시할 대화가 없습니다.".into()));
                    }
                    self.history_source = "CLI에서 불러온 대화 기록".into();
                    self.history_events = None;
                    self.history_handle.take();
                }
                acp::Event::Error(_) | acp::Event::Permission { .. } => {
                    self.history_events = None;
                    self.history_handle.take();
                    self.load_indexed_history();
                    self.history_source = "CLI에서 기록을 불러오지 못해 검색 인덱스를 표시합니다. 일부 내용이 없을 수 있습니다.".into();
                }
                _ => {}
            }
        }
        let follow = self.live_scroll.max_offset().y + self.live_scroll.offset().y <= px(30.0);
        while let Some(event) = self.events.as_ref().and_then(|rx| rx.try_recv().ok()) {
            changed = true;
            match event {
                acp::Event::Ready => {
                    self.ready = true;
                    self.live_status = "대화 준비됨".into();
                }
                acp::Event::UserText(text) => {
                    if let Some((_, previous)) = self
                        .live_content
                        .last_mut()
                        .filter(|(role, _)| role == "사용자")
                    {
                        previous.push_str(&text);
                    } else {
                        self.live_content.push(("사용자".into(), text));
                    }
                }
                acp::Event::Text(text) => {
                    if let Some((role, previous)) = self
                        .live_content
                        .last_mut()
                        .filter(|(role, _)| role == "에이전트")
                    {
                        let _ = role;
                        previous.push_str(&text);
                    } else {
                        self.live_content.push(("에이전트".into(), text));
                    }
                }
                acp::Event::Tool(update) => activity::record(&mut self.live_activity, update),
                acp::Event::Permission {
                    request_id,
                    title,
                    options,
                } => {
                    self.permission = Some((request_id, title, options));
                    self.live_status = "권한 선택 대기 중".into();
                }
                acp::Event::Finished(reason) => {
                    self.busy = false;
                    self.permission = None;
                    self.live_status = format!("완료: {reason}");
                    if self.refresh_after_first_turn {
                        self.refresh_after_first_turn = false;
                        self.refresh();
                    }
                }
                acp::Event::Closed => {
                    self.busy = false;
                    self.ready = false;
                    self.permission = None;
                    self.command.take();
                    self.live_status = "세션이 종료됐습니다. 기록은 유지됩니다.".into();
                }
                acp::Event::CloseUnsupported => {
                    self.busy = false;
                    self.live_status = "이 CLI는 세션 종료를 지원하지 않습니다.".into();
                }
                acp::Event::Error(error) => {
                    self.busy = false;
                    self.ready = false;
                    self.permission = None;
                    self.live_status = format!("오류: {error}");
                }
            }
        }
        if changed && follow {
            self.live_scroll.scroll_to_bottom();
        }
        changed
    }
    fn refresh(&mut self) {
        self.error = None;
        self.list_events = None;
        self.list_handle.take();
        match session_list::start() {
            Ok((handle, events)) => {
                self.list_handle = Some(handle);
                self.list_events = Some(events);
                self.list_source = "세션 목록 불러오는 중".into();
            }
            Err(e) => {
                if self.delete_verify.take().is_some() {
                    self.delete_notice =
                        Some("삭제 명령은 완료됐지만 CLI 목록을 확인하지 못했습니다.".into());
                }
                self.list_source = format!("CLI 목록 실패: {e}. 로컬 목록을 표시합니다.");
                match data::conversations(&self.root) {
                    Ok(items) => self.conversations = items,
                    Err(error) => {
                        self.conversations.clear();
                        self.error = Some(error);
                    }
                }
                self.selected = 0;
                if self.tab == Tab::Conversations {
                    self.load();
                }
            }
        }
        match data::logs(&self.root) {
            Ok(v) => self.logs = v,
            Err(e) => {
                self.logs.clear();
                if self.error.is_none() {
                    self.error = Some(e);
                }
            }
        }
        self.selected_log = None;
        self.log_content.clear();
        self.status = if data::cli_running() {
            "CLI 프로세스 감지됨"
        } else {
            "CLI 프로세스 감지 안 됨"
        }
        .into();
        if !self.filter.is_empty() {
            self.search(self.filter.clone());
        }
    }
    fn load(&mut self) {
        self.history_events = None;
        self.history_handle.take();
        self.history_buffer.clear();
        self.history_activity.clear();
        self.selected_activity = None;
        let item = self.conversations.get(self.selected).cloned();
        if self.tab == Tab::Conversations {
            if let Some(item) = item {
                if let Some(path) = item.workspace.filter(|p| p.is_absolute() && p.is_dir()) {
                    match acp::start(path, Some(item.id)) {
                        Ok((handle, events)) => {
                            self.history_handle = Some(handle);
                            self.history_events = Some(events);
                            self.content = vec![(
                                "안내".into(),
                                "CLI에서 대화 기록을 불러오는 중입니다.".into(),
                            )];
                            self.history_source = "대화 기록 불러오는 중".into();
                            return;
                        }
                        Err(_) => {}
                    }
                }
            }
        }
        self.load_indexed_history();
        self.history_source = "검색 인덱스를 표시합니다. 일부 내용이 없을 수 있습니다.".into();
    }
    fn load_indexed_history(&mut self) {
        let value = self
            .conversations
            .get(self.selected)
            .map(|v| data::transcript(&self.root, &v.id));
        self.content = match value {
            Some(Ok(v)) if v.is_empty() => vec![(
                "안내".into(),
                "검색 인덱스에 표시할 내용이 없습니다.".into(),
            )],
            Some(Ok(v)) => v,
            Some(Err(e)) => vec![("읽기 오류".into(), e)],
            None => vec![],
        };
    }
}
impl Render for Viewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let search = entity.clone();
        let refresh = entity.clone();
        let new_session = entity.clone();
        let return_session = entity.clone();
        let resume = entity.clone();
        let delete_selected = entity.clone();
        let close_delete_dialog = entity.clone();
        let confirm_delete = entity.clone();
        let start = entity.clone();
        let send = entity.clone();
        let cancel = entity.clone();
        let toggle_logs = entity.clone();
        let close_session = entity.clone();
        let search_logs = entity.clone();
        let toggle_favorites_filter = entity.clone();
        let add_project = entity.clone();
        let filter = self.filter.to_lowercase();
        let log_filter = self.log_filter.to_lowercase();
        let operation_locked =
            self.busy || self.delete_handle.is_some() || self.delete_verify.is_some();
        let mut projects: Vec<(String, Vec<(usize, &data::Conversation)>)> = Vec::new();
        for (i, conversation) in self.conversations.iter().enumerate().filter(|(_, c)| {
            (!self.favorites_only || self.favorites.contains(&c.id))
                && (c.title.to_lowercase().contains(&filter) || self.search_matches.contains(&c.id))
        }) {
            let project = conversation
                .workspace
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| "프로젝트 폴더 없음".into());
            if let Some((_, sessions)) = projects.iter_mut().find(|(name, _)| *name == project) {
                sessions.push((i, conversation));
            } else {
                projects.push((project, vec![(i, conversation)]));
            }
        }
        if filter.is_empty() && !self.favorites_only {
            for path in &self.registered_projects {
                let project = path.to_string_lossy().into_owned();
                if !projects.iter().any(|(name, _)| *name == project) {
                    projects.push((project, Vec::new()));
                }
            }
        }
        let no_results = projects.is_empty() && (!filter.is_empty() || self.favorites_only);
        let title = if self.tab == Tab::Live {
            if self.resume_id.is_some() {
                "대화 이어가기".to_owned()
            } else {
                "새 대화".to_owned()
            }
        } else {
            self.conversations
                .get(self.selected)
                .map(|x| x.title.clone())
                .unwrap_or_else(|| "대화를 선택하세요".into())
        };
        let messages = if self.tab == Tab::Live {
            &self.live_content
        } else {
            &self.content
        };
        let displayed_messages: Vec<_> =
            messages.iter().filter(|(role, _)| role != "작업").collect();
        let turns = turn_previews(messages);
        let panel_turns = turns.clone();
        let turn_target = entity.clone();
        let turn_popover = Popover::with_opener(
            "turn-navigation",
            move |toggle| {
                Button::new("turns-toggle", "")
                    .icon(IconName::List)
                    .name("대화 탐색")
                    .variant(ButtonVariant::Ghost)
                    .size(ControlSize::Sm)
                    .on_click(move |_, window, cx| toggle(window, cx))
            },
            move |close, _, _| {
                div()
                    .w(px(280.))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .child(format!("대화 턴 · {}개", panel_turns.len())),
                    )
                    .child(
                        div()
                            .id("turn-list")
                            .max_h(px(360.))
                            .overflow_y_scroll()
                            .when(panel_turns.is_empty(), |d| {
                                d.text_sm().child("이동할 사용자 메시지가 없습니다.")
                            })
                            .children(panel_turns.into_iter().enumerate().map(
                                move |(number, (index, text))| {
                                    let target = turn_target.clone();
                                    let close = close.clone();
                                    Button::new(
                                        ("turn", index),
                                        format!("{}  {}", number + 1, text),
                                    )
                                    .size(ControlSize::Sm)
                                    .variant(ButtonVariant::Ghost)
                                    .full_width()
                                    .on_click(
                                        move |_, window, cx| {
                                            target.update(cx, |v, cx| {
                                                v.live_scroll.scroll_to_top_of_item(index);
                                                cx.notify();
                                            });
                                            close(window, cx);
                                        },
                                    )
                                },
                            )),
                    )
            },
        );
        let permission = self.permission.clone();
        let actions = if self.tab == Tab::Live {
            &self.live_activity
        } else {
            &self.history_activity
        };
        let selected_detail = self.selected_activity.and_then(|i| actions.get(i)).cloned();

        let sidebar = div()
            .w(px(260.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1a1d1d))
            .border_r_1()
            .border_color(rgb(0x353a38))
            .child(
                div()
                    .px_4()
                    .pt_5()
                    .pb_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("세션"),
                    )
                    .child(
                        Button::new("new-session", "+ 새 대화")
                            .disabled(operation_locked)
                            .on_click(move |_, _, cx| {
                                new_session.update(cx, |v, cx| {
                                    if v.tab == Tab::Conversations {
                                        let path = v
                                            .conversations
                                            .get(v.selected)
                                            .and_then(|c| c.workspace.as_ref())
                                            .map(|p| p.to_string_lossy().into_owned())
                                            .unwrap_or_default();
                                        v.workspace
                                            .update(cx, |input, cx| input.set_text(path, cx));
                                    }
                                    v.prepare_live(None);
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .when(self.tab == Tab::Live && self.ready, |d| {
                d.child(
                    div().px_5().pb_2().flex().justify_end().child(
                        Button::new("close-session", "세션 종료")
                            .disabled(self.busy)
                            .on_click(move |_, _, cx| {
                                close_session.update(cx, |v, cx| {
                                    if let Some(tx) = &v.command {
                                        if tx.send(acp::Command::Close).is_ok() {
                                            v.busy = true;
                                            v.live_status = "세션 종료 중".into();
                                        } else {
                                            v.live_status = "CLI 연결이 종료되었습니다".into();
                                            v.ready = false;
                                        }
                                    }
                                    cx.notify();
                                });
                            }),
                    ),
                )
            })
            .child(
                div()
                    .px_3()
                    .pb_3()
                    .flex()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child(Input::new(&self.query)))
                    .child(Button::new("search", "검색").on_click(move |_, _, cx| {
                        search.update(cx, |v, cx| {
                            let query = v.query.read(cx).text().to_owned();
                            v.search(query);
                            cx.notify();
                        });
                    })),
            )
            .when_some(self.search_error.clone(), |d, error| {
                d.child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_xs()
                        .text_color(rgb(0xffa49a))
                        .child(error),
                )
            })
            .child(
                div().px_3().pb_3().child(
                    Button::new(
                        "favorites-filter",
                        if self.favorites_only {
                            "모든 세션 보기"
                        } else {
                            "즐겨찾기만 보기"
                        },
                    )
                    .size(ControlSize::Sm)
                    .disabled(!self.favorites_ready)
                    .on_click(move |_, _, cx| {
                        toggle_favorites_filter.update(cx, |v, cx| {
                            v.favorites_only = !v.favorites_only;
                            cx.notify();
                        });
                    }),
                ),
            )
            .when_some(self.favorites_error.clone(), |d, error| {
                d.child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_xs()
                        .text_color(rgb(0xffa49a))
                        .child(error),
                )
            })
            .when(!self.filter.is_empty(), |d| {
                d.child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_xs()
                        .text_color(rgb(0x929a96))
                        .child("대화 내용은 검색 인덱스에 있는 범위에서 찾습니다."),
                )
            })
            .when(self.command.is_some() && self.tab != Tab::Live, |d| {
                d.child(div().px_3().pb_3().child(
                    Button::new("return-live", "열린 대화로 돌아가기").on_click(move |_, _, cx| {
                        return_session.update(cx, |v, cx| {
                            v.tab = Tab::Live;
                            v.selected_activity = None;
                            cx.notify();
                        });
                    }),
                ))
            })
            .child(
                div()
                    .px_4()
                    .pb_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(rgb(0x929a96))
                    .child(div().child("프로젝트"))
                    .child(
                        Button::new("add-project", "+ 폴더 추가")
                            .size(ControlSize::Sm)
                            .variant(ButtonVariant::Ghost)
                            .disabled(!self.projects_ready || operation_locked)
                            .on_click(move |_, window, cx| {
                                let chosen = cx.prompt_for_paths(PathPromptOptions {
                                    files: false,
                                    directories: true,
                                    multiple: false,
                                    prompt: Some("프로젝트 폴더 선택".into()),
                                });
                                let target = add_project.clone();
                                window
                                    .spawn(cx, async move |cx| {
                                        let result = chosen.await;
                                        let _ = cx.update(|_, cx| {
                                            target.update(cx, |v, cx| {
                                                match result {
                                                    Ok(Ok(Some(paths))) => {
                                                        if let Some(path) = paths.into_iter().next()
                                                        {
                                                            v.add_project(path);
                                                        }
                                                    }
                                                    Ok(Ok(None)) => {}
                                                    _ => {
                                                        v.projects_error = Some(
                                                            "프로젝트 폴더를 선택하지 못했습니다."
                                                                .into(),
                                                        )
                                                    }
                                                }
                                                cx.notify();
                                            });
                                        });
                                    })
                                    .detach();
                            }),
                    ),
            )
            .when_some(self.projects_error.clone(), |d, error| {
                d.child(
                    div()
                        .px_3()
                        .pb_2()
                        .text_xs()
                        .text_color(rgb(0xffa49a))
                        .child(error),
                )
            })
            .child(
                div()
                    .px_4()
                    .pb_2()
                    .text_xs()
                    .text_color(rgb(0x929a96))
                    .child(self.list_source.clone()),
            )
            .child(
                div()
                    .id("session-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .when(no_results, |d| {
                        d.child(
                            div()
                                .px_4()
                                .py_2()
                                .text_sm()
                                .text_color(rgb(0x929a96))
                                .child(if self.favorites_only && filter.is_empty() {
                                    "즐겨찾기한 세션이 없습니다."
                                } else {
                                    "검색 결과가 없습니다."
                                }),
                        )
                    })
                    .children(projects.into_iter().enumerate().map(
                        |(project_index, (project, sessions))| {
                            let is_collapsed = self.collapsed_projects.contains(&project);
                            let project_entity = entity.clone();
                            let project_key = project.clone();
                            let path = PathBuf::from(&project);
                            let project_name = path
                                .file_name()
                                .and_then(|name| name.to_str())
                                .filter(|name| !name.is_empty())
                                .unwrap_or(&project)
                                .to_owned();
                            let new_for_project = entity.clone();
                            let new_path = project.clone();
                            let remove_entity = entity.clone();
                            let remove_path = path.clone();
                            let registered = self.registered_projects.contains(&path);
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .px_2()
                                        .pt_2()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            Button::new(
                                                ("project-toggle", project_index),
                                                format!(
                                                    "{} {}",
                                                    if is_collapsed { "▸" } else { "▾" },
                                                    project_name
                                                ),
                                            )
                                            .size(ControlSize::Sm)
                                            .variant(ButtonVariant::Ghost)
                                            .on_click(
                                                move |_, _, cx| {
                                                    project_entity.update(cx, |v, cx| {
                                                        if !v
                                                            .collapsed_projects
                                                            .remove(&project_key)
                                                        {
                                                            v.collapsed_projects
                                                                .insert(project_key.clone());
                                                        }
                                                        cx.notify();
                                                    });
                                                },
                                            ),
                                        )
                                        .when(path.is_absolute(), |d| {
                                            d.child(
                                                Button::new(
                                                    ("project-new", project_index),
                                                    "+ 대화",
                                                )
                                                .size(ControlSize::Sm)
                                                .variant(ButtonVariant::Ghost)
                                                .disabled(operation_locked)
                                                .on_click(move |_, _, cx| {
                                                    new_for_project.update(cx, |v, cx| {
                                                        v.workspace.update(cx, |input, cx| {
                                                            input.set_text(new_path.clone(), cx)
                                                        });
                                                        v.prepare_live(None);
                                                        cx.notify();
                                                    });
                                                }),
                                            )
                                        })
                                        .when(registered, |d| {
                                            d.child(
                                                Button::new(
                                                    ("project-unregister", project_index),
                                                    "해제",
                                                )
                                                .size(ControlSize::Sm)
                                                .variant(ButtonVariant::Ghost)
                                                .disabled(!self.projects_ready)
                                                .on_click(move |_, _, cx| {
                                                    remove_entity.update(cx, |v, cx| {
                                                        v.unregister_project(&remove_path);
                                                        cx.notify();
                                                    });
                                                }),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .px_4()
                                        .text_xs()
                                        .text_color(rgb(0x929a96))
                                        .child(project),
                                )
                                .when(!is_collapsed, |d| {
                                    d.children(sessions.into_iter().map(|(i, c)| {
                                        let entity = entity.clone();
                                        let favorite_entity = entity.clone();
                                        let id = c.id.clone();
                                        let favorited = self.favorites.contains(&c.id);
                                        div()
                                            .mx_2()
                                            .my_1()
                                            .rounded_md()
                                            .flex()
                                            .items_center()
                                            .when(
                                                self.tab == Tab::Conversations
                                                    && self.selected == i,
                                                |d| d.bg(rgb(0x343d39)),
                                            )
                                            .child(
                                                div()
                                                    .id(("session", i))
                                                    .flex_1()
                                                    .min_w_0()
                                                    .px_3()
                                                    .py_2()
                                                    .when(!operation_locked, |d| d.cursor_pointer())
                                                    .text_sm()
                                                    .child(c.title.clone())
                                                    .when(!c.modified.is_empty(), |d| {
                                                        d.child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(rgb(0x929a96))
                                                                .child(
                                                                    c.modified.replace('T', " "),
                                                                ),
                                                        )
                                                    })
                                                    .on_click(move |_, _, cx| {
                                                        entity.update(cx, |v, cx| {
                                                            if !v.busy
                                                                && v.delete_handle.is_none()
                                                                && v.delete_verify.is_none()
                                                            {
                                                                v.tab = Tab::Conversations;
                                                                v.selected = i;
                                                                v.load();
                                                                cx.notify();
                                                            }
                                                        });
                                                    }),
                                            )
                                            .child(
                                                Button::new(
                                                    ("favorite", i),
                                                    if favorited {
                                                        "★ 해제"
                                                    } else {
                                                        "☆ 추가"
                                                    },
                                                )
                                                .size(ControlSize::Sm)
                                                .variant(ButtonVariant::Ghost)
                                                .disabled(!self.favorites_ready)
                                                .on_click(move |_, _, cx| {
                                                    favorite_entity.update(cx, |v, cx| {
                                                        v.toggle_favorite(&id);
                                                        cx.notify();
                                                    });
                                                }),
                                            )
                                    }))
                                })
                        },
                    )),
            )
            .child(
                div().p_3().border_t_1().border_color(rgb(0x353a38)).child(
                    Button::new("refresh", "목록 새로고침")
                        .disabled(operation_locked)
                        .on_click(move |_, _, cx| {
                            refresh.update(cx, |v, cx| {
                                v.refresh();
                                cx.notify();
                            });
                        }),
                ),
            );

        let chat = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(0x121514))
            .child(
                div()
                    .h(px(68.))
                    .flex_none()
                    .px_6()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(0x353a38))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_xs().text_color(rgb(0x929a96)).child("대화"))
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(title),
                            ),
                    )
                    .when(
                        self.tab == Tab::Conversations
                            && self.conversations.get(self.selected).is_some(),
                        |d| {
                            d.child(
                                Button::new("resume", "이어서 대화")
                                    .disabled(operation_locked)
                                    .on_click(move |_, _, cx| {
                                        resume.update(cx, |v, cx| {
                                            let item = v.conversations.get(v.selected).cloned();
                                            let id = item.as_ref().map(|c| c.id.clone());
                                            let path = item
                                                .and_then(|c| c.workspace)
                                                .map(|p| p.to_string_lossy().into_owned())
                                                .unwrap_or_default();
                                            v.workspace
                                                .update(cx, |input, cx| input.set_text(path, cx));
                                            v.prepare_live(id);
                                            cx.notify();
                                        });
                                    }),
                            )
                        },
                    )
                    .when(
                        self.tab == Tab::Conversations
                            && self.conversations.get(self.selected).is_some(),
                        |d| {
                            d.child(
                                Button::new("delete-session", "삭제")
                                    .disabled(operation_locked || self.command.is_some())
                                    .on_click(move |_, _, cx| {
                                        delete_selected.update(cx, |v, cx| {
                                            v.preview_delete();
                                            cx.notify();
                                        });
                                    }),
                            )
                        },
                    ),
            )
            .when(self.tab == Tab::Live, |d| {
                d.child(
                    div()
                        .px_5()
                        .py_3()
                        .flex()
                        .gap_2()
                        .items_center()
                        .border_b_1()
                        .border_color(rgb(0x292f2c))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(PathInput::new("workspace", &self.workspace).directories()),
                        )
                        .child(
                            Button::new("open", "대화 열기")
                                .disabled(operation_locked)
                                .on_click(move |_, _, cx| {
                                    start.update(cx, |v, cx| {
                                        let path =
                                            PathBuf::from(v.workspace.read(cx).text().trim());
                                        if !path.is_absolute() || !path.is_dir() {
                                            v.live_status = "작업 폴더를 선택하세요".into();
                                            cx.notify();
                                            return;
                                        }
                                        if let Some(tx) = v.command.take() {
                                            let _ = tx.send(acp::Command::Shutdown);
                                        }
                                        v.ready = false;
                                        v.permission = None;
                                        v.live_content.clear();
                                        v.live_activity.clear();
                                        v.selected_activity = None;
                                        v.live_status = "CLI 시작 중".into();
                                        match acp::start(path, v.resume_id.clone()) {
                                            Ok((tx, rx)) => {
                                                v.refresh_after_first_turn = v.resume_id.is_none();
                                                v.command = Some(tx);
                                                v.events = Some(rx);
                                            }
                                            Err(e) => {
                                                v.events = None;
                                                v.live_status = format!("오류: {e}");
                                            }
                                        }
                                        cx.notify();
                                    });
                                }),
                        ),
                )
            })
            .when(self.tab == Tab::Conversations, |d| {
                d.child(
                    div()
                        .px_6()
                        .py_2()
                        .text_xs()
                        .text_color(rgb(0x929a96))
                        .child(self.history_source.clone()),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .w(px(36.))
                            .flex_none()
                            .h_full()
                            .pt_3()
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(turn_popover)
                            .child(
                                div()
                                    .id("turn-markers")
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .overflow_y_scroll()
                                    .children(
                                        turns.iter().step_by(turns.len().div_ceil(24).max(1)).map(
                                            |(index, _)| {
                                                let target = entity.clone();
                                                let index = *index;
                                                div()
                                                    .id(("turn-marker", index))
                                                    .w_full()
                                                    .h(px(18.))
                                                    .flex()
                                                    .justify_center()
                                                    .items_center()
                                                    .cursor_pointer()
                                                    .child(
                                                        div()
                                                            .w(px(4.))
                                                            .h(px(12.))
                                                            .rounded_full()
                                                            .bg(rgb(0x707b75)),
                                                    )
                                                    .on_click(move |_, _, cx| {
                                                        target.update(cx, |v, cx| {
                                                            v.live_scroll
                                                                .scroll_to_top_of_item(index);
                                                            cx.notify();
                                                        });
                                                    })
                                            },
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("chat-messages")
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.live_scroll)
                            .px_6()
                            .py_3()
                            .children(displayed_messages.iter().map(|(role, body)| {
                                div()
                                    .py_3()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(0x9faaa4))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(role.clone()),
                                    )
                                    .child(
                                        div()
                                            .px_4()
                                            .py_3()
                                            .rounded_lg()
                                            .bg(if role == "사용자" {
                                                rgb(0x273630)
                                            } else {
                                                rgb(0x202524)
                                            })
                                            .text_sm()
                                            .child(body.clone()),
                                    )
                            })),
                    ),
            )
            .when(self.tab == Tab::Live, |d| {
                d.child(
                    div()
                        .px_5()
                        .py_4()
                        .border_t_1()
                        .border_color(rgb(0x353a38))
                        .flex()
                        .gap_2()
                        .items_end()
                        .child(div().flex_1().min_w_0().child(Input::new(&self.prompt)))
                        .child(
                            Button::new("send", "전송")
                                .primary()
                                .disabled(!self.ready || self.busy)
                                .on_click(move |_, _, cx| {
                                    send.update(cx, |v, cx| {
                                        let message = v.prompt.read(cx).text().trim().to_owned();
                                        if message.is_empty() {
                                            return;
                                        }
                                        if let Some(tx) = &v.command {
                                            if tx
                                                .send(acp::Command::Prompt(message.clone()))
                                                .is_ok()
                                            {
                                                v.live_content.push(("사용자".into(), message));
                                                v.live_scroll.scroll_to_bottom();
                                                v.busy = true;
                                                v.live_status = "실행 중".into();
                                                v.prompt.update(cx, |p, cx| p.set_text("", cx));
                                            } else {
                                                v.live_status = "CLI 연결이 종료되었습니다".into();
                                                v.ready = false;
                                            }
                                        }
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(Button::new("cancel", "중지").disabled(!self.busy).on_click(
                            move |_, _, cx| {
                                cancel.update(cx, |v, cx| {
                                    if let Some(tx) = &v.command {
                                        let _ = tx.send(acp::Command::Cancel);
                                    }
                                    v.permission = None;
                                    v.live_status = "중지 요청 중".into();
                                    cx.notify();
                                });
                            },
                        )),
                )
            });

        let status = div()
            .w(px(300.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(0x1a1d1d))
            .border_l_1()
            .border_color(rgb(0x353a38))
            .child(
                div()
                    .h(px(68.))
                    .px_4()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(0x353a38))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("상태"),
                    )
                    .child(
                        Button::new("toggle-logs", if self.show_logs { "상태" } else { "로그" })
                            .on_click(move |_, _, cx| {
                                toggle_logs.update(cx, |v, cx| {
                                    v.show_logs = !v.show_logs;
                                    cx.notify();
                                });
                            }),
                    ),
            )
            .child(
                div()
                    .px_4()
                    .py_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .border_b_1()
                    .border_color(rgb(0x353a38))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(0x929a96))
                            .child("ANTIGRAVITY CLI"),
                    )
                    .child(
                        Badge::new(if self.command.is_some() && self.ready {
                            "CLI 연결됨".to_owned()
                        } else {
                            self.status.clone()
                        })
                        .tone(Tone::Neutral)
                        .dot(),
                    )
                    .child(div().text_xs().text_color(rgb(0x929a96)).child("현재 대화"))
                    .child(div().text_sm().child(self.live_status.clone())),
            )
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    div()
                        .px_4()
                        .py_2()
                        .text_sm()
                        .text_color(rgb(0xffa49a))
                        .child(e),
                )
            })
            .when_some(self.delete_notice.clone(), |d, text| {
                d.child(div().px_4().py_2().text_sm().child(text))
            })
            .when_some(permission, |d, (request_id, title, options)| {
                d.child(
                    div()
                        .px_4()
                        .py_3()
                        .flex_none()
                        .border_b_1()
                        .border_color(rgb(0x514737))
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("권한 요청"),
                        )
                        .child(
                            div()
                                .id("permission-detail")
                                .max_h(px(180.))
                                .overflow_y_scroll()
                                .text_sm()
                                .child(title),
                        )
                        .child(
                            div().flex().flex_wrap().gap_2().children(
                                options
                                    .into_iter()
                                    .enumerate()
                                    .map(|(i, (option_id, label))| {
                                        let entity = entity.clone();
                                        let request_id = request_id.clone();
                                        Button::new(("permission", i), label).on_click(
                                            move |_, _, cx| {
                                                entity.update(cx, |v, cx| {
                                                    if let Some(tx) = &v.command {
                                                        if tx
                                                            .send(acp::Command::Permission {
                                                                request_id: request_id.clone(),
                                                                option_id: option_id.clone(),
                                                            })
                                                            .is_ok()
                                                        {
                                                            v.permission = None;
                                                            v.live_status = "실행 중".into();
                                                        }
                                                    }
                                                    cx.notify();
                                                });
                                            },
                                        )
                                    }),
                            ),
                        ),
                )
            })
            .when(!self.show_logs, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .px_4()
                        .py_4()
                        .gap_2()
                        .child(div().text_xs().text_color(rgb(0x929a96)).child("작업 내역"))
                        .child(
                            div()
                                .id("activity-list")
                                .flex_1()
                                .overflow_y_scroll()
                                .when(actions.is_empty(), |d| {
                                    d.text_sm()
                                        .text_color(rgb(0x929a96))
                                        .child("표시할 작업이 없습니다.")
                                })
                                .children(actions.iter().enumerate().map(|(i, action)| {
                                    let entity = entity.clone();
                                    div()
                                        .id(("activity", i))
                                        .py_2()
                                        .text_sm()
                                        .cursor_pointer()
                                        .border_b_1()
                                        .border_color(rgb(0x303734))
                                        .when(self.selected_activity == Some(i), |d| {
                                            d.bg(rgb(0x343d39))
                                        })
                                        .child(action.title.clone())
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(rgb(0x929a96))
                                                .child(action.status_label().to_owned()),
                                        )
                                        .on_click(move |_, _, cx| {
                                            entity.update(cx, |v, cx| {
                                                v.selected_activity = Some(i);
                                                cx.notify();
                                            });
                                        })
                                })),
                        ),
                )
                .when_some(selected_detail, |d, action| {
                    d.child(
                        div()
                            .h(px(220.))
                            .flex_none()
                            .px_4()
                            .py_3()
                            .border_t_1()
                            .border_color(rgb(0x353a38))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(0x929a96))
                                    .child("선택한 작업 상세 · CLI 제공 내용"),
                            )
                            .child(div().text_sm().child(format!(
                                "{} · {}",
                                action.title,
                                action.status_label()
                            )))
                            .child(
                                div()
                                    .id("activity-detail")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .text_xs()
                                    .child(if action.log.is_empty() {
                                        "CLI가 제공한 상세 로그가 없습니다.".to_owned()
                                    } else {
                                        action.log
                                    }),
                            ),
                    )
                })
            })
            .when(self.show_logs, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .px_3()
                        .py_3()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x929a96))
                                .child("최근 로그 · 최대 200개"),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(div().flex_1().min_w_0().child(Input::new(&self.log_query)))
                                .child(Button::new("search-logs", "검색").on_click(
                                    move |_, _, cx| {
                                        search_logs.update(cx, |v, cx| {
                                            v.log_filter = v.log_query.read(cx).text().to_owned();
                                            cx.notify();
                                        });
                                    },
                                )),
                        )
                        .child(
                            div()
                                .id("log-list")
                                .h(px(180.))
                                .flex_none()
                                .overflow_y_scroll()
                                .children(
                                    self.logs
                                        .iter()
                                        .enumerate()
                                        .filter(|(_, p)| {
                                            p.file_name()
                                                .unwrap_or_default()
                                                .to_string_lossy()
                                                .to_lowercase()
                                                .contains(&log_filter)
                                        })
                                        .map(|(i, p)| {
                                            let entity = entity.clone();
                                            let name = p
                                                .file_name()
                                                .unwrap_or_default()
                                                .to_string_lossy()
                                                .into_owned();
                                            div()
                                                .id(("log", i))
                                                .px_2()
                                                .py_2()
                                                .rounded_md()
                                                .text_xs()
                                                .cursor_pointer()
                                                .when(self.selected_log == Some(i), |d| {
                                                    d.bg(rgb(0x343d39))
                                                })
                                                .child(name)
                                                .on_click(move |_, _, cx| {
                                                    entity.update(cx, |v, cx| {
                                                        if let Some(path) = v.logs.get(i) {
                                                            v.log_content = data::log_tail(path)
                                                                .unwrap_or_else(|e| {
                                                                    format!("읽기 오류: {e}")
                                                                });
                                                            v.selected_log = Some(i);
                                                        }
                                                        cx.notify();
                                                    });
                                                })
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(0x929a96))
                                .child("파일 끝부분 · 최대 128 KiB"),
                        )
                        .child(
                            div()
                                .id("log-content")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .text_xs()
                                .child(self.log_content.clone()),
                        ),
                )
            });

        FocusScope::new(&self.focus)
            .root()
            .size_full()
            .flex()
            .bg(rgb(0x121514))
            .text_color(rgb(0xecebe7))
            .font_family("IBM Plex Sans")
            .child(sidebar)
            .child(chat)
            .child(status)
            .when_some(self.delete_prompt.clone(), |root, candidate| {
                let message = format!(
                    "‘{}’ 세션을 삭제합니다. 복구할 수 없습니다.\n\n세션 ID: {}",
                    candidate.title, candidate.id
                );
                root.child(
                    ConfirmDialog::new(
                        "delete-confirm",
                        "세션을 삭제할까요?",
                        message,
                        move |_, cx| {
                            close_delete_dialog.update(cx, |v, cx| {
                                v.delete_prompt = None;
                                cx.notify();
                            });
                        },
                    )
                    .confirm("삭제")
                    .destructive()
                    .on_confirm(move |_, cx| {
                        confirm_delete.update(cx, |v, cx| {
                            v.execute_delete(candidate.clone());
                            cx.notify();
                        });
                    }),
                )
            })
    }
}
#[cfg(test)]
mod tests {
    use super::turn_previews;

    #[test]
    fn turn_targets_follow_visible_messages_and_preserve_unicode() {
        let messages = vec![
            ("사용자".into(), "\n첫 번째 질문".into()),
            ("작업".into(), "도구 기록".into()),
            ("에이전트".into(), "응답".into()),
            ("사용자".into(), "가".repeat(70)),
        ];
        let turns = turn_previews(&messages);
        assert_eq!(turns[0], (0, "첫 번째 질문".into()));
        assert_eq!(turns[1], (2, "가".repeat(60)));
    }
}

fn main() {
    gpui_platform::application()
        .with_assets(ely_core::Assets)
        .run(|cx: &mut App| {
            ely_core::init(cx).expect("Ely 초기화 실패");
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            Theme::set_mode(Mode::Dark, cx);
            let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(900.), px(600.))),
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| Viewer::new(window, cx)),
            )
            .expect("창을 열 수 없습니다");
            cx.activate(true);
        });
}
