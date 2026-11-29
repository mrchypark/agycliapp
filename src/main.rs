mod acp;
mod data;
use ely_core::{
    buttons::Button,
    data_display::{Badge, Tone},
    forms::{Input, PathInput, TextInput},
    primitives::FocusScope,
    theme::{Mode, Theme},
};
use gpui::{
    App, Bounds, Context, Entity, FocusHandle, ScrollHandle, Window, WindowBounds, WindowOptions,
    div, prelude::*, px, rgb, size,
};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Conversations,
    Logs,
    Live,
}
struct Viewer {
    root: PathBuf,
    conversations: Vec<data::Conversation>,
    logs: Vec<PathBuf>,
    tab: Tab,
    selected: usize,
    content: Vec<(String, String)>,
    status: String,
    error: Option<String>,
    focus: FocusHandle,
    query: Entity<TextInput>,
    filter: String,
    workspace: Entity<TextInput>,
    prompt: Entity<TextInput>,
    command: Option<acp::Handle>,
    events: Option<Receiver<acp::Event>>,
    live_content: Vec<(String, String)>,
    live_scroll: ScrollHandle,
    live_status: String,
    ready: bool,
    busy: bool,
    permission: Option<(serde_json::Value, String, Vec<(String, String)>)>,
    resume_id: Option<String>,
}
impl Viewer {
    fn prepare_live(&mut self, resume_id: Option<String>) {
        if let Some(tx) = self.command.take() {
            let _ = tx.send(acp::Command::Shutdown);
        }
        self.events = None;
        self.ready = false;
        self.busy = false;
        self.permission = None;
        self.live_content.clear();
        self.live_status = "작업 폴더를 선택하세요".into();
        self.resume_id = resume_id;
        self.tab = Tab::Live;
    }
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut v = Self {
            root: data::root(),
            conversations: vec![],
            logs: vec![],
            tab: Tab::Conversations,
            selected: 0,
            content: vec![],
            status: String::new(),
            error: None,
            focus: cx.focus_handle(),
            query: cx
                .new(|cx| TextInput::new(window, cx).placeholder("제목 또는 로그 파일명 검색")),
            filter: String::new(),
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
            permission: None,
            resume_id: None,
        };
        v.refresh();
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
                acp::Event::Tool(text) => self.live_content.push(("작업".into(), text)),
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
        match data::conversations(&self.root) {
            Ok(v) => self.conversations = v,
            Err(e) => {
                self.conversations.clear();
                self.error = Some(e);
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
        self.status = if data::cli_running() {
            "CLI 프로세스 감지됨"
        } else {
            "CLI 프로세스 감지 안 됨"
        }
        .into();
        self.selected = 0;
        self.load();
    }
    fn load(&mut self) {
        let value = match self.tab {
            Tab::Conversations => self
                .conversations
                .get(self.selected)
                .map(|v| data::transcript(&self.root, &v.id)),
            Tab::Logs => self
                .logs
                .get(self.selected)
                .map(|p| data::log_tail(p).map(|s| vec![("로그".into(), s)])),
            Tab::Live => None,
        };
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
        let rows: Vec<String> = match self.tab {
            Tab::Conversations => self.conversations.iter().map(|x| x.title.clone()).collect(),
            Tab::Logs => self
                .logs
                .iter()
                .map(|p| {
                    p.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
            Tab::Live => vec![],
        };
        let heading = match self.tab {
            Tab::Conversations => self
                .conversations
                .get(self.selected)
                .map(|x| x.title.clone()),
            Tab::Logs => rows.get(self.selected).cloned(),
            Tab::Live => Some("새 대화".into()),
        }
        .unwrap_or_else(|| "항목을 선택하세요".into());
        let tab_convos = entity.clone();
        let tab_logs = entity.clone();
        let refresh = entity.clone();
        let search = entity.clone();
        let live_tab = entity.clone();
        let return_live = entity.clone();
        let resume = entity.clone();
        let filter = self.filter.to_lowercase();
        if self.tab == Tab::Live {
            let back = entity.clone();
            let start = entity.clone();
            let send = entity.clone();
            let cancel = entity.clone();
            let permission = self.permission.clone();
            return FocusScope::new(&self.focus)
                .root()
                .size_full()
                .flex()
                .flex_col()
                .bg(rgb(0x151718))
                .text_color(rgb(0xecebe7))
                .font_family("IBM Plex Sans")
                .child(
                    div()
                        .h(px(66.))
                        .px_5()
                        .flex()
                        .items_center()
                        .gap_3()
                        .border_b_1()
                        .border_color(rgb(0x343735))
                        .child(Button::new("back", "기록").disabled(self.busy).on_click(
                            move |_, _, cx| {
                                back.update(cx, |v, cx| {
                                    v.tab = Tab::Conversations;
                                    v.refresh();
                                    cx.notify();
                                });
                            },
                        ))
                        .child(div().text_lg().child(if self.resume_id.is_some() {
                            "대화 이어가기"
                        } else {
                            "새 로컬 대화"
                        }))
                        .child(Badge::new(self.live_status.clone()).tone(Tone::Neutral)),
                )
                .child(
                    div()
                        .px_5()
                        .py_3()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .child(PathInput::new("workspace", &self.workspace).directories()),
                        )
                        .child(
                            Button::new("new", "대화 열기")
                                .disabled(self.busy)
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
                                        v.live_status = "CLI 시작 중".into();
                                        match acp::start(path, v.resume_id.clone()) {
                                            Ok((tx, rx)) => {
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
                .child(
                    div()
                        .id("live-messages")
                        .flex_1()
                        .overflow_y_scroll()
                        .track_scroll(&self.live_scroll)
                        .px_6()
                        .children(self.live_content.iter().map(|(role, body)| {
                            div()
                                .py_3()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .child(Badge::new(role.clone()))
                                .child(div().child(body.clone()))
                        })),
                )
                .when_some(permission, |d, (request_id, title, options)| {
                    d.child(
                        div()
                            .px_5()
                            .py_3()
                            .border_t_1()
                            .border_color(rgb(0x46423a))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .id("permission-detail")
                                    .max_h(px(200.))
                                    .overflow_y_scroll()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .children(options.into_iter().enumerate().map(
                                        |(i, (option_id, label))| {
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
                                        },
                                    )),
                            ),
                    )
                })
                .child(
                    div()
                        .px_5()
                        .py_4()
                        .border_t_1()
                        .border_color(rgb(0x343735))
                        .flex()
                        .gap_2()
                        .items_end()
                        .child(div().flex_1().child(Input::new(&self.prompt)))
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
                .into_any_element();
        }
        FocusScope::new(&self.focus).root().size_full().flex().flex_col().bg(rgb(0x151718)).text_color(rgb(0xecebe7)).font_family("IBM Plex Sans")
            .child(div().h(px(66.)).px_5().flex().items_center().justify_between().border_b_1().border_color(rgb(0x343735))
                .child(div().flex().items_center().gap_3().child(div().text_lg().font_weight(gpui::FontWeight::SEMIBOLD).child("Antigravity Viewer"))
                    .child(Badge::new(self.status.clone()).tone(Tone::Neutral).dot()))
                .child(Button::new("refresh", "새로고침").on_click(move |_,_,cx| { refresh.update(cx, |v,cx| { v.refresh(); cx.notify(); }); })))
            .child(div().flex().flex_1().min_h_0()
                .child(div().w(px(300.)).flex_none().flex().flex_col().border_r_1().border_color(rgb(0x343735))
                    .child(div().p_3().flex().gap_2()
                        .child(Button::new("conversations", "대화").on_click(move |_,_,cx| { tab_convos.update(cx, |v,cx| { v.tab=Tab::Conversations; v.selected=0; v.load(); cx.notify(); }); }))
                        .child(Button::new("logs", "로그").on_click(move |_,_,cx| { tab_logs.update(cx, |v,cx| { v.tab=Tab::Logs; v.selected=0; v.load(); cx.notify(); }); }))
                        .child(Button::new("live", "새 대화").disabled(self.busy).on_click(move |_,_,cx| { live_tab.update(cx, |v,cx| { v.prepare_live(None); cx.notify(); }); })))
                    .when(self.command.is_some(), |d| d.child(div().px_3().pb_2().child(Button::new("return-live", "열린 대화로 돌아가기").on_click(move |_,_,cx| { return_live.update(cx, |v,cx| { v.tab=Tab::Live; cx.notify(); }); }))))
                    .child(div().px_3().pb_3().flex().gap_2().child(div().flex_1().min_w_0().child(Input::new(&self.query)))
                        .child(Button::new("search", "검색").on_click(move |_,_,cx| { search.update(cx, |v,cx| { v.filter = v.query.read(cx).text().to_owned(); cx.notify(); }); })))
                    .child(div().id("list").flex_1().overflow_y_scroll().children(rows.into_iter().enumerate().filter(move |(_,title)| title.to_lowercase().contains(&filter)).map(|(i, title)| {
                        let e=entity.clone(); div().id(("row",i)).px_4().py_3().border_b_1().border_color(rgb(0x292c2b)).when(i == self.selected, |d| d.bg(rgb(0x303835))).cursor_pointer().on_click(move |_,_,cx| { e.update(cx, |v,cx| { v.selected=i; v.load(); cx.notify(); }); }).child(title)
                    }))))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().px_6().py_4().border_b_1().border_color(rgb(0x343735)).flex().items_center().justify_between().child(div().text_lg().child(heading)).when(self.tab == Tab::Conversations && self.conversations.get(self.selected).is_some(), |d| d.child(Button::new("resume", "이어서 대화").disabled(self.busy).on_click(move |_,_,cx| { resume.update(cx, |v,cx| { let item = v.conversations.get(v.selected).cloned(); let id = item.as_ref().map(|x| x.id.clone()); let path = item.and_then(|x| x.workspace).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default(); v.workspace.update(cx, |input,cx| input.set_text(path,cx)); v.prepare_live(id); cx.notify(); }); }))))
                    .child(div().px_6().py_2().text_sm().text_color(rgb(0xaaaead)).child(match self.tab { Tab::Conversations => "검색 인덱스의 텍스트 · 전체 기록과 정확한 메시지 순서는 보장되지 않습니다", Tab::Logs => "최신 로그 200개 · 파일 끝부분 최대 128 KiB · 새로고침으로 갱신", Tab::Live => "" }))
                    .child(div().id("content").flex_1().overflow_y_scroll().px_6().pb_6().children(self.content.iter().map(|(role,body)| div().py_3().flex().flex_col().gap_2().child(Badge::new(role.clone())).child(div().text_sm().child(body.clone())))))
                    .when_some(self.error.clone(), |d,e| d.child(div().px_6().py_2().text_color(rgb(0xffa49a)).child(e))))).into_any_element()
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
                    ..Default::default()
                },
                |window, cx| cx.new(|cx| Viewer::new(window, cx)),
            )
            .expect("창을 열 수 없습니다");
            cx.activate(true);
        });
}
