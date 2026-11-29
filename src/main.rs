mod data;
use ely_core::{
    buttons::Button,
    data_display::{Badge, Tone},
    theme::{Mode, Theme},
};
use gpui::{
    App, Bounds, Context, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Conversations,
    Logs,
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
}
impl Viewer {
    fn new() -> Self {
        let mut v = Self {
            root: data::root(),
            conversations: vec![],
            logs: vec![],
            tab: Tab::Conversations,
            selected: 0,
            content: vec![],
            status: String::new(),
            error: None,
        };
        v.refresh();
        v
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
        };
        let heading = match self.tab {
            Tab::Conversations => self
                .conversations
                .get(self.selected)
                .map(|x| x.title.clone()),
            Tab::Logs => rows.get(self.selected).cloned(),
        }
        .unwrap_or_else(|| "항목을 선택하세요".into());
        let tab_convos = entity.clone();
        let tab_logs = entity.clone();
        let refresh = entity.clone();
        div().size_full().flex().flex_col().bg(rgb(0x151718)).text_color(rgb(0xecebe7)).font_family("IBM Plex Sans")
            .child(div().h(px(66.)).px_5().flex().items_center().justify_between().border_b_1().border_color(rgb(0x343735))
                .child(div().flex().items_center().gap_3().child(div().text_lg().font_weight(gpui::FontWeight::SEMIBOLD).child("Antigravity Viewer"))
                    .child(Badge::new(self.status.clone()).tone(Tone::Neutral).dot()))
                .child(Button::new("refresh", "새로고침").on_click(move |_,_,cx| { refresh.update(cx, |v,cx| { v.refresh(); cx.notify(); }); })))
            .child(div().flex().flex_1().min_h_0()
                .child(div().w(px(300.)).flex_none().flex().flex_col().border_r_1().border_color(rgb(0x343735))
                    .child(div().p_3().flex().gap_2()
                        .child(Button::new("conversations", "대화").on_click(move |_,_,cx| { tab_convos.update(cx, |v,cx| { v.tab=Tab::Conversations; v.selected=0; v.load(); cx.notify(); }); }))
                        .child(Button::new("logs", "로그").on_click(move |_,_,cx| { tab_logs.update(cx, |v,cx| { v.tab=Tab::Logs; v.selected=0; v.load(); cx.notify(); }); })))
                    .child(div().id("list").flex_1().overflow_y_scroll().children(rows.into_iter().enumerate().map(|(i, title)| {
                        let e=entity.clone(); div().id(("row",i)).px_4().py_3().border_b_1().border_color(rgb(0x292c2b)).when(i == self.selected, |d| d.bg(rgb(0x303835))).cursor_pointer().on_click(move |_,_,cx| { e.update(cx, |v,cx| { v.selected=i; v.load(); cx.notify(); }); }).child(title)
                    }))))
                .child(div().flex_1().min_w_0().flex().flex_col()
                    .child(div().px_6().py_4().border_b_1().border_color(rgb(0x343735)).text_lg().child(heading))
                    .child(div().px_6().py_2().text_sm().text_color(rgb(0xaaaead)).child(match self.tab { Tab::Conversations => "검색 인덱스의 텍스트 · 전체 기록과 정확한 메시지 순서는 보장되지 않습니다", Tab::Logs => "최신 로그 200개 · 파일 끝부분 최대 128 KiB · 새로고침으로 갱신" }))
                    .child(div().id("content").flex_1().overflow_y_scroll().px_6().pb_6().children(self.content.iter().map(|(role,body)| div().py_3().flex().flex_col().gap_2().child(Badge::new(role.clone())).child(div().text_sm().child(body.clone())))))
                    .when_some(self.error.clone(), |d,e| d.child(div().px_6().py_2().text_color(rgb(0xffa49a)).child(e)))))
    }
}
fn main() {
    gpui_platform::application()
        .with_assets(ely_core::Assets)
        .run(|cx: &mut App| {
            ely_core::init(cx).expect("Ely 초기화 실패");
            Theme::set_mode(Mode::Dark, cx);
            let bounds = Bounds::centered(None, size(px(1100.), px(720.)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..Default::default()
                },
                |_, cx| cx.new(|_| Viewer::new()),
            )
            .expect("창을 열 수 없습니다");
            cx.activate(true);
        });
}
