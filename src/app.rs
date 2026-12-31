//! 应用状态与交互逻辑。
use crate::dsho::{self, Batch, Job};
use crate::editor::Editor;
use crate::markdown::Markdown;
use crate::navigation::{ACTIONS, Palette, SessionPicker};
use crate::session::{self, ChatMsg, Role, SessionInfo};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

#[derive(Clone, Copy, PartialEq)]
pub enum View {
    List,
    Scroll,
    Chat,
    Resume,
    Confirm,
    Input,
}

#[derive(Clone, Copy, PartialEq)]
pub enum ScrollKind {
    Detail,
    Logs,
    Result,
}

#[derive(Clone, Copy, PartialEq)]
pub enum RowKind {
    Run,
    Job,
    Batch,
}

pub struct Row {
    pub kind: RowKind,
    pub id: String,
    pub job: Option<Job>,
    pub batch: Option<Batch>,
}

#[derive(Default)]
pub struct ChatState {
    pub queue: VecDeque<String>,
    failed: bool,
    pub context: session::ContextUsage,
    pub session_id: Option<String>,
    pub msgs: Vec<ChatMsg>,
    pub streaming: String,
    pub formatted: crate::markdown::ChatMarkdown,
    pub thinking: String,
    pub tool_lines: Vec<String>,
    pub warnings: Vec<String>,
    pub running_tools: Vec<(String, String)>,
    pub busy: bool,
    pub follow: bool,
    pub input: Editor,
    pub scroll: u16,
    pub cwd: Option<PathBuf>,
    history_index: Option<usize>,
    history_draft: String,
    pub cancelled: bool,
    pub tab_cands: Vec<String>,
    pub tab_last: String,
    pub tab_idx: usize,
}

impl ChatState {
    fn scroll_by(&mut self, delta: i16) {
        self.scroll = self.scroll.saturating_add_signed(delta);
        self.follow = false;
    }

    fn history(&mut self, previous: bool) {
        let start = self.history_index.unwrap_or(self.msgs.len());
        let index = if previous {
            self.msgs[..start]
                .iter()
                .rposition(|m| m.role == Role::User)
        } else {
            self.msgs
                .iter()
                .enumerate()
                .skip(start + 1)
                .find(|(_, m)| m.role == Role::User)
                .map(|(i, _)| i)
        };
        if let Some(i) = index {
            if self.history_index.is_none() {
                self.history_draft = self.input.text().to_owned();
            }
            self.input.set(self.msgs[i].text.clone());
            self.history_index = Some(i);
        } else if !previous && self.history_index.take().is_some() {
            self.input.set(std::mem::take(&mut self.history_draft));
        }
    }
}

pub enum ChatEvent {
    Usage(u64),
    Window(u64),
    Session(String),
    Thinking(String),
    Text(String),
    Tool {
        call_id: String,
        tool: String,
        input: String,
    },
    ToolResult {
        call_id: String,
        result: String,
        failure: Option<String>,
    },
    Final(String),
    Error(String),
    Ignore,
    Done,
}

pub struct App {
    // 列表
    pub rows: Vec<Row>,
    pub run_count: usize,
    pub job_count: usize,
    pub selected: usize,
    pub list_offset: usize,
    // 视图
    pub view: View,
    pub markdown: Option<Markdown>,
    // 滚动视图（详情/日志/结果/文件）
    pub scroll_kind: ScrollKind,
    pub content: String,
    pub content_scroll: u16,
    pub content_ref: String,
    // 确认
    pub confirm_msg: String,
    pub confirm_ref: String,
    // 输入（新任务）
    pub input: Editor,
    // 聊天
    pub chat: ChatState,
    // 会话恢复
    pub picker: SessionPicker,
    pub palette: Palette,
    pub details: bool,
    pub show_thinking: bool,
    pub leader: Option<Instant>,
    drafts: HashMap<String, (Editor, VecDeque<String>)>,
    // 消息与状态
    pub msg: String,
    pub msg_at: Option<Instant>,
    pub err: String,
    pub web_ui: String,
    pub auto: bool,
    pub spinner: usize,
    // 聊天通道与取消
    pending_pin: Option<PathBuf>,
    chat_tx: Sender<ChatEvent>,
    chat_child: Arc<Mutex<Turn>>,
    // 刷新
    pub last_refresh: Option<Instant>,
}

impl App {
    pub fn new(chat_tx: Sender<ChatEvent>) -> Self {
        App {
            rows: Vec::new(),
            run_count: 0,
            job_count: 0,
            selected: 0,
            list_offset: 0,
            view: View::Chat,
            markdown: None,
            scroll_kind: ScrollKind::Detail,
            content: String::new(),
            content_scroll: 0,
            content_ref: String::new(),
            confirm_msg: String::new(),
            confirm_ref: String::new(),
            input: Editor::default(),
            chat: ChatState {
                follow: true,
                ..Default::default()
            },
            picker: SessionPicker::default(),
            palette: Palette::default(),
            details: false,
            show_thinking: false,
            leader: None,
            drafts: HashMap::new(),
            msg: String::new(),
            msg_at: None,
            err: String::new(),
            web_ui: "headless".to_string(),
            auto: true,
            spinner: 0,
            pending_pin: None,
            chat_tx,
            chat_child: Arc::new(Mutex::new(Turn::default())),
            last_refresh: None,
        }
    }

    pub fn prune_msg(&mut self) {
        if let Some(t) = self.msg_at
            && t.elapsed() > Duration::from_secs(6)
        {
            self.msg.clear();
            self.msg_at = None;
        }
    }

    pub fn set_msg(&mut self, s: String) {
        self.msg = s;
        self.msg_at = Some(Instant::now());
    }

    // ---------- 刷新 ----------

    pub fn refresh(&mut self) {
        self.last_refresh = Some(Instant::now());
        match dsho::fetch_status() {
            Ok(st) => {
                self.err.clear();
                self.web_ui = dsho::web_ui_string(&st.web_ui);
                self.apply_status(st);
            }
            Err(e) => self.err = e,
        }
    }

    fn apply_status(&mut self, st: dsho::StatusResp) {
        let prev_id = self
            .rows
            .get(self.selected)
            .map(|r| r.id.clone())
            .unwrap_or_default();

        self.rows.clear();
        for j in &st.running {
            self.rows.push(Row {
                kind: RowKind::Run,
                id: j.id.clone(),
                job: Some(j.clone()),
                batch: None,
            });
        }
        self.run_count = st.running.len();
        for j in &st.recent {
            self.rows.push(Row {
                kind: RowKind::Job,
                id: j.id.clone(),
                job: Some(j.clone()),
                batch: None,
            });
        }
        self.job_count = self.run_count + st.recent.len();
        for b in &st.batches {
            self.rows.push(Row {
                kind: RowKind::Batch,
                id: b.id.clone(),
                job: None,
                batch: Some(b.clone()),
            });
        }

        if !prev_id.is_empty() {
            for (i, r) in self.rows.iter().enumerate() {
                if r.id == prev_id {
                    self.selected = i;
                    break;
                }
            }
        }
        if self.rows.is_empty() {
            self.selected = 0;
        } else if self.selected >= self.rows.len() {
            self.selected = self.rows.len() - 1;
        }
    }

    // ---------- 按键 ----------

    /// 返回 true 表示退出。
    pub fn on_key(&mut self, key: KeyEvent) -> bool {
        if let Some(preview) = &mut self.markdown {
            if preview.key(key) {
                self.markdown = None;
            }
            return false;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            return self.handle_ctrl_c();
        }
        if matches!(self.view, View::List | View::Chat) && !self.chat.busy {
            let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
            if self
                .leader
                .take()
                .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
            {
                match key.code {
                    KeyCode::Char('l') => self.open_resume(),
                    KeyCode::Char('n') => self.open_chat(),
                    KeyCode::Esc => {}
                    _ => return false,
                }
                return false;
            }
            if ctrl {
                match key.code {
                    KeyCode::Char('x') => self.leader = Some(Instant::now()),
                    KeyCode::Char('o') => self.open_resume(),
                    KeyCode::Char('p') => {
                        self.palette = Palette {
                            query: Some(String::new()),
                            selected: 0,
                            from_list: self.view == View::List || self.palette.from_list,
                        };
                        self.view = View::Chat;
                    }
                    _ if self.view == View::Chat => return self.handle_chat(key),
                    _ => {}
                }
                return false;
            }
        }
        match self.view {
            View::List => self.handle_list(key),
            View::Scroll => self.handle_scroll(key),
            View::Chat => self.handle_chat(key),
            View::Resume => self.handle_resume(key),
            View::Confirm => self.handle_confirm(key),
            View::Input => self.handle_input(key),
        }
    }

    fn handle_ctrl_c(&mut self) -> bool {
        match self.view {
            View::List => true,
            View::Chat if self.chat.busy => {
                self.cancel_chat_turn();
                false
            }
            View::Chat => {
                self.back_to_list();
                false
            }
            View::Resume => {
                self.close_resume();
                false
            }
            _ => {
                self.back_to_list();
                false
            }
        }
    }

    fn handle_list(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Up => self.move_sel(-1),
            KeyCode::Down => self.move_sel(1),
            KeyCode::PageUp => self.move_sel(-10),
            KeyCode::PageDown => self.move_sel(10),
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = self.rows.len().saturating_sub(1),
            KeyCode::Enter => self.open_detail(),
            KeyCode::Esc => return true,
            KeyCode::Char('j') => self.move_sel(1),
            KeyCode::Char('k') => self.move_sel(-1),
            KeyCode::Char('g') => self.selected = 0,
            KeyCode::Char('G') => self.selected = self.rows.len().saturating_sub(1),
            KeyCode::Char('q') => return true,
            KeyCode::Char('l') => self.show_logs(),
            KeyCode::Char('r') => self.show_result(),
            KeyCode::Char('f') => self.show_files(),
            KeyCode::Char('c') => self.ask_cancel(),
            KeyCode::Char('n') => self.start_new(),
            KeyCode::Char('o') => self.view = View::Chat,
            KeyCode::Char('R') => self.refresh(),
            KeyCode::Char('t') => {
                self.auto = !self.auto;
                self.set_msg(format!("自动刷新已{}", if self.auto { "开" } else { "关" }));
            }
            _ => {}
        }
        false
    }

    fn move_sel(&mut self, d: isize) {
        if self.rows.is_empty() {
            return;
        }
        let n = self.rows.len() as isize;
        let mut v = self.selected as isize + d;
        if v < 0 {
            v = 0;
        }
        if v >= n {
            v = n - 1;
        }
        self.selected = v as usize;
    }

    fn handle_scroll(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char('m') if self.scroll_kind == ScrollKind::Result => {
                match Markdown::result(self.content.clone()) {
                    Ok(preview) => self.markdown = Some(preview),
                    Err(error) => self.set_msg(error),
                }
            }
            KeyCode::Up => self.content_scroll = self.content_scroll.saturating_sub(1),
            KeyCode::Down => self.content_scroll = self.content_scroll.saturating_add(1),
            KeyCode::PageUp => self.content_scroll = self.content_scroll.saturating_sub(10),
            KeyCode::PageDown => self.content_scroll = self.content_scroll.saturating_add(10),
            KeyCode::Home => self.content_scroll = 0,
            KeyCode::End => self.content_scroll = u16::MAX,
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('h') => self.back_to_list(),
            KeyCode::Char('j') => self.content_scroll = self.content_scroll.saturating_add(1),
            KeyCode::Char('k') => self.content_scroll = self.content_scroll.saturating_sub(1),
            KeyCode::Char('g') => self.content_scroll = 0,
            KeyCode::Char('G') => self.content_scroll = u16::MAX,
            _ => {}
        }
        false
    }

    fn handle_confirm(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => self.do_cancel(),
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Char('q') => {
                self.back_to_list()
            }
            _ => {}
        }
        false
    }

    pub fn on_paste(&mut self, text: &str) {
        if let Some(preview) = &mut self.markdown {
            preview.paste(text);
            return;
        }
        match self.view {
            View::Input => self.input.paste(text),
            View::Chat => {
                self.palette.selected = 0;
                if let Some(query) = &mut self.palette.query {
                    query.push_str(&text.split_whitespace().collect::<Vec<_>>().join(" "));
                } else {
                    self.chat.input.paste(text);
                }
            }
            View::Resume => {
                self.picker
                    .query
                    .push_str(&text.split_whitespace().collect::<Vec<_>>().join(" "));
                self.picker.filter();
            }
            _ => {}
        }
    }

    fn handle_input(&mut self, key: KeyEvent) -> bool {
        if !self.input.handle(key) {
            match key.code {
                KeyCode::Enter => self.submit_input(),
                KeyCode::Esc => self.back_to_list(),
                _ => {}
            }
        }
        false
    }

    fn handle_resume(&mut self, key: KeyEvent) -> bool {
        let p = &mut self.picker;
        match key.code {
            KeyCode::Up => p.step(-1),
            KeyCode::Down => p.step(1),
            KeyCode::PageUp => p.step(-10),
            KeyCode::PageDown => p.step(10),
            KeyCode::Home => p.step(isize::MIN),
            KeyCode::End => p.step(isize::MAX),
            KeyCode::Enter => {
                if let Some(s) = p.current().cloned()
                    && let Err(error) = self.restore(s)
                {
                    self.picker.error = error;
                }
            }
            KeyCode::Esc => self.close_resume(),
            KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                p.local = !p.local;
                p.filter();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                p.query.push(c);
                p.filter();
            }
            KeyCode::Backspace => {
                p.query.pop();
                p.filter();
            }
            _ => {}
        }
        false
    }

    fn handle_chat(&mut self, key: KeyEvent) -> bool {
        if key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('t') {
            if key.kind == crossterm::event::KeyEventKind::Press {
                self.show_thinking = !self.show_thinking;
            }
            return false;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let actions = self.palette.matches(self.chat.input.text());
        let popup = self.palette.query.is_some();
        if !self.chat.busy && (popup || !actions.is_empty()) {
            let count = actions.len().max(1);
            match key.code {
                KeyCode::Up => self.palette.selected = (self.palette.selected + count - 1) % count,
                KeyCode::Down => self.palette.selected = (self.palette.selected + 1) % count,
                KeyCode::Esc => {
                    if !popup {
                        self.chat.input.clear();
                    } else if self.palette.from_list {
                        self.view = View::List;
                    }
                    self.palette = Palette::default();
                }
                KeyCode::Enter | KeyCode::Tab if key.modifiers.is_empty() => {
                    if let Some(action) = actions.get(self.palette.selected) {
                        if self.palette.from_list
                            && matches!(action.name, "/sessions" | "/resume" | "/mmm")
                        {
                            self.view = View::List;
                        }
                        self.palette = Palette::default();
                        if !popup && key.code == KeyCode::Tab {
                            self.chat.input.set(format!("{} ", action.name));
                        } else {
                            if !popup {
                                self.chat.input.clear();
                            }
                            self.run_slash(action.name);
                        }
                    }
                }
                _ if popup => {
                    let query = self.palette.query.as_mut().unwrap();
                    match key.code {
                        KeyCode::Backspace => {
                            query.pop();
                        }
                        KeyCode::Char(c) if !ctrl => query.push(c),
                        _ => {}
                    }
                    self.palette.selected = 0;
                }
                _ => return self.edit_chat(key),
            }
            return false;
        }
        self.edit_chat(key)
    }

    fn edit_chat(&mut self, key: KeyEvent) -> bool {
        self.palette.selected = 0;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc if self.chat.busy => self.cancel_chat_turn(),
            KeyCode::Esc => self.back_to_list(),
            KeyCode::PageUp => self.chat.scroll_by(-10),
            KeyCode::PageDown => self.chat.scroll_by(10),
            KeyCode::Home if ctrl || self.chat.input.text().is_empty() => {
                self.chat.scroll = 0;
                self.chat.follow = false;
            }
            KeyCode::End if ctrl || self.chat.input.text().is_empty() => self.chat.follow = true,
            KeyCode::Tab if !self.chat.busy => self.complete_id(),
            _ if self.chat.input.handle(key) => {}
            KeyCode::Enter => {
                let input = self.chat.input.text().to_string();
                if input.starts_with('/') && !input.contains('\n') {
                    if self.chat.busy && input.split_whitespace().next() != Some("/queue") {
                        self.chat_notice("请等本轮结束后再执行该命令。".into());
                        return false;
                    }
                    self.chat.input.clear();
                    self.chat.tab_cands.clear();
                    self.run_slash(input.trim());
                } else if !input.trim().is_empty() {
                    if self.chat.busy || !self.chat.queue.is_empty() {
                        self.chat.queue.push_back(input);
                        self.reset_chat_input();
                    } else {
                        self.chat_send(input);
                    }
                }
            }
            KeyCode::Up => self.chat.history(true),
            KeyCode::Down => self.chat.history(false),
            _ => {}
        }
        false
    }

    pub fn on_mouse(&mut self, ev: MouseEvent) {
        match ev.kind {
            MouseEventKind::ScrollUp => self.wheel(-1),
            MouseEventKind::ScrollDown => self.wheel(1),
            _ => {}
        }
    }

    fn wheel(&mut self, dir: isize) {
        if let Some(preview) = &mut self.markdown {
            preview.wheel(dir as i16);
            return;
        }
        match self.view {
            View::List => {
                for _ in 0..3 {
                    if dir < 0 {
                        self.move_sel(-1);
                    } else {
                        self.move_sel(1);
                    }
                }
            }
            View::Scroll => {
                if dir < 0 {
                    self.content_scroll = self.content_scroll.saturating_sub(3);
                } else {
                    self.content_scroll = self.content_scroll.saturating_add(3);
                }
            }
            View::Chat => self.chat.scroll_by((dir * 3) as i16),
            View::Resume => self.picker.step(dir * 3),
            _ => {}
        }
    }

    // ---------- 列表动作 ----------

    fn selected_row(&self) -> Option<&Row> {
        self.rows.get(self.selected)
    }

    fn open_detail(&mut self) {
        let (id, batch, job) = {
            let Some(row) = self.selected_row() else {
                return;
            };
            (row.id.clone(), row.batch.clone(), row.job.clone())
        };
        self.content_ref = id;
        self.content_scroll = 0;
        self.scroll_kind = ScrollKind::Detail;
        self.content = if let Some(b) = &batch {
            batch_detail(b)
        } else if let Some(j) = &job {
            job_detail(j)
        } else {
            String::new()
        };
        self.view = View::Scroll;
    }

    fn ensure_job(&mut self) -> Option<Job> {
        let job = {
            let row = self.selected_row()?;
            row.job.clone()
        };
        match job {
            Some(j) => {
                self.content_ref = j.id.clone();
                Some(j)
            }
            None => {
                self.set_msg("批次没有日志/结果/文件，请选择任务".into());
                None
            }
        }
    }

    fn show_logs(&mut self) {
        let Some(job) = self.ensure_job() else {
            return;
        };
        match dsho::run_json::<dsho::LogsResp>(&["logs", &job.id, "--json", "-n", "200"]) {
            Ok(r) => {
                self.scroll_kind = ScrollKind::Logs;
                self.content = if r.lines.is_empty() {
                    "(暂无日志)".into()
                } else {
                    r.lines.join("\n")
                };
                self.content_scroll = 0;
                self.view = View::Scroll;
            }
            Err(e) => self.set_msg(format!("读取日志失败: {e}")),
        }
    }

    fn show_result(&mut self) {
        let Some(job) = self.ensure_job() else {
            return;
        };
        match dsho::run_json::<dsho::ResultResp>(&["result", &job.id, "--json"]) {
            Ok(r) => {
                self.scroll_kind = ScrollKind::Result;
                self.content = match r.result {
                    Some(s) if !s.trim().is_empty() => s,
                    _ => format!("(无答案) 状态: {}", r.job.status),
                };
                self.content_scroll = 0;
                self.view = View::Scroll;
            }
            Err(e) => self.set_msg(format!("读取结果失败: {e}")),
        }
    }

    fn show_files(&mut self) {
        let Some(job) = self.ensure_job() else {
            return;
        };
        match dsho::run_json::<dsho::FilesResp>(&["files", &job.id, "--json"]) {
            Ok(r) => self.markdown = Some(Markdown::files(r)),
            Err(e) => self.set_msg(format!("读取文件失败: {e}")),
        }
    }

    fn ask_cancel(&mut self) {
        let (id, kind) = {
            let Some(row) = self.selected_row() else {
                return;
            };
            (row.id.clone(), row.kind)
        };
        self.confirm_ref = id.clone();
        self.confirm_msg = format!("取消 {} {} ?", row_kind_name(kind), id);
        self.view = View::Confirm;
    }

    fn do_cancel(&mut self) {
        let reference = self.confirm_ref.clone();
        let msg = match dsho::run_text(&["cancel", &reference]) {
            Ok(s) => first_line(&s).to_string(),
            Err(e) => format!("取消失败: {e}"),
        };
        self.set_msg(msg);
        self.back_to_list();
        self.refresh();
    }

    fn start_new(&mut self) {
        self.input.clear();
        self.view = View::Input;
    }

    fn submit_input(&mut self) {
        let task = self.input.text().to_string();
        if task.trim().is_empty() {
            self.back_to_list();
            return;
        }
        // 创建任务后自动进入 chat：以任务文本为首条消息，交互式执行
        self.input.clear();
        self.open_chat();
        self.chat_send(task);
    }

    // ---------- 聊天 ----------

    pub fn project_chat(&mut self, path: PathBuf) -> Result<(), String> {
        match std::fs::read_to_string(&path) {
            Ok(id) => {
                let s = session::resolve_session(&id)?;
                if (s.id != id && s.id != format!("session-{id}"))
                    || std::path::Path::new(&s.cwd)
                        != std::env::current_dir().map_err(|e| e.to_string())?
                {
                    return Err("主管理会话 ID 或工作目录不匹配".into());
                }
                self.restore(s)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.pending_pin = Some(path);
                Ok(())
            }
            Err(e) => Err(e.to_string()),
        }
    }

    fn open_chat(&mut self) {
        self.pending_pin = None;
        self.save_draft();
        self.palette = Palette::default();
        self.chat = ChatState {
            follow: true,
            ..Default::default()
        };
        self.view = View::Chat;
    }

    fn back_to_list(&mut self) {
        self.palette = Palette::default();
        self.view = View::List;
        self.content_scroll = 0;
        self.input.clear();
    }

    fn reset_chat_input(&mut self) {
        self.chat.input.clear();
        self.chat.tab_cands.clear();
        self.chat.history_index = None;
        self.chat.history_draft.clear();
    }

    fn chat_send(&mut self, text: String) {
        self.reset_chat_input();
        self.start_turn(text);
    }

    fn run_next(&mut self) {
        if !self.chat.busy
            && let Some(text) = self.chat.queue.pop_front()
        {
            self.start_turn(text);
        }
    }

    fn start_turn(&mut self, text: String) {
        self.chat.failed = false;
        self.chat.cancelled = false;
        self.chat_child = Arc::new(Mutex::new(Turn::default()));
        self.chat.msgs.push(ChatMsg {
            role: Role::User,
            text: text.clone(),
            ..Default::default()
        });
        self.chat.streaming.clear();
        self.chat.thinking.clear();
        self.chat.tool_lines.clear();
        self.chat.running_tools.clear();
        self.chat.warnings.clear();
        self.chat.busy = true;
        self.chat.follow = true;
        self.chat.scroll = 0;

        let tx = self.chat_tx.clone();
        let session_id = self.chat.session_id.clone();
        let child_slot = Arc::clone(&self.chat_child);
        spawn_chat_turn(tx, text, session_id, self.chat.cwd.clone(), child_slot);
    }

    fn cancel_chat_turn(&mut self) {
        self.chat.cancelled = true;
        if let Ok(mut slot) = self.chat_child.lock() {
            slot.cancelled = true;
            if let Some(child) = slot.child.as_mut() {
                let _ = child.kill();
            }
        }
    }

    pub fn on_chat_event(&mut self, ev: ChatEvent) {
        match ev {
            ChatEvent::Session(id) => {
                if !id.is_empty() {
                    if let Some(path) = self.pending_pin.take() {
                        use std::io::Write;
                        if let Err(e) = std::fs::File::create_new(path)
                            .and_then(|mut f| f.write_all(id.as_bytes()))
                        {
                            self.set_msg(format!("未固定主管理会话：{e}"));
                        }
                    }
                    self.chat.session_id = Some(id);
                }
            }
            ChatEvent::Thinking(t) => self.chat.thinking = t,
            ChatEvent::Text(t) => self.chat.streaming.push_str(&t),
            ChatEvent::Tool {
                call_id,
                tool,
                input,
            } => {
                self.chat.running_tools.push((call_id, tool.clone()));
                let mut line = format!("🔧 {tool}");
                if !input.is_empty() {
                    line.push_str("  ");
                    line.push_str(&truncate(&input, 80));
                }
                self.chat.tool_lines.push(line);
            }
            ChatEvent::ToolResult {
                call_id,
                result,
                failure,
            } => {
                let calls = &mut self.chat.running_tools;
                let name = calls
                    .iter()
                    .position(|(id, _)| id == &call_id)
                    .map(|i| calls.remove(i).1)
                    .unwrap_or_else(|| "工具".into());
                if let Some(code) = failure {
                    let warning = tool_warning(&name, &code, &result);
                    if !self.chat.warnings.contains(&warning) {
                        self.chat.warnings.push(warning);
                    }
                    self.chat
                        .tool_lines
                        .push(format!("   ✗ {name} · {}", truncate(result.trim(), 180)));
                } else {
                    self.chat
                        .tool_lines
                        .push(format!("   ✓ {}", truncate(result.trim(), 160)));
                }
            }
            ChatEvent::Final(t) => {
                if !t.is_empty() {
                    self.chat.streaming = t;
                }
            }
            ChatEvent::Error(e) => {
                self.chat.failed = true;
                self.chat
                    .tool_lines
                    .push(format!("错误: {}", truncate(&e, 160)));
            }
            ChatEvent::Usage(n) => self.chat.context.used = Some(n),
            ChatEvent::Window(n) => self.chat.context.limit = Some(n),
            ChatEvent::Ignore => {}
            ChatEvent::Done => {
                let text = std::mem::take(&mut self.chat.streaming);
                self.chat.running_tools.clear();
                let warnings = std::mem::take(&mut self.chat.warnings);
                let tools = std::mem::take(&mut self.chat.tool_lines);
                let thinking = std::mem::take(&mut self.chat.thinking);
                let text = if self.chat.cancelled {
                    format!("{text}\n已中断")
                } else if text.is_empty() && tools.is_empty() && thinking.is_empty() {
                    "(无输出)".to_string()
                } else {
                    text
                };
                self.chat.msgs.push(ChatMsg {
                    role: Role::Assistant,
                    text,
                    tools,
                    warnings,
                    thinking,
                });
                self.chat.busy = false;
                if !self.chat.queue.is_empty() {
                    if self.chat.cancelled || self.chat.failed || self.chat.session_id.is_none() {
                        self.chat_notice(
                            "队列已暂停，输入 /queue run 继续或 /queue clear 清空。".into(),
                        );
                    } else {
                        self.run_next();
                    }
                }
            }
        }
    }

    fn queue_command(&mut self, arg: &str) {
        if self.chat.queue.is_empty() {
            self.chat_notice("等待队列为空。".into());
            return;
        }
        match arg {
            "" => {
                let mut list = String::from(
                    "等待队列（/queue 序号 移除，/queue clear 清空，/queue run 继续）",
                );
                for (i, task) in self.chat.queue.iter().enumerate() {
                    list.push_str(&format!("\n{}. {}", i + 1, task));
                }
                self.chat_notice(list);
            }
            "clear" => {
                self.chat.queue.clear();
                self.chat_notice("已清空等待队列。".into());
            }
            "run" if self.chat.busy => self.chat_notice("当前任务结束后会自动继续。".into()),
            "run" => self.run_next(),
            _ => {
                if let Some(i) = arg.parse::<usize>().ok().and_then(|n| n.checked_sub(1))
                    && self.chat.queue.remove(i).is_some()
                {
                    self.chat_notice(format!("已移除第 {} 条等待任务。", i + 1));
                } else {
                    self.chat_notice("请输入有效序号，或使用 /queue 查看队列。".into());
                }
            }
        }
    }

    fn run_slash(&mut self, input: &str) {
        let (command, arg) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
        match command {
            "/queue" => self.queue_command(arg.trim()),
            "/resume" | "/sessions" if arg.trim().is_empty() => self.open_resume(),
            "/resume" | "/sessions" => {
                if let Err(error) =
                    session::resolve_session(arg.trim()).and_then(|s| self.restore(s))
                {
                    self.chat_notice(error);
                }
            }
            "/mmm" | "/md" => {
                let cwd = self.active_cwd();
                let reply = if arg.is_empty() && self.view == View::Chat {
                    self.chat
                        .msgs
                        .iter()
                        .rev()
                        .find(|msg| msg.role == Role::Assistant && !msg.text.trim().is_empty())
                        .map(|msg| msg.text.clone())
                } else {
                    None
                };
                match Markdown::open(&cwd, arg, reply) {
                    Ok(preview) => self.markdown = Some(preview),
                    Err(error) if self.view == View::List => self.set_msg(error),
                    Err(error) => self.chat_notice(error),
                }
            }
            "/recover" => {
                let guidance = "请基于原会话继续。先核对当前作业列表和已保存的结果，不要使用上一进程的作业 ID，也不要自动重跑已完成的操作。若需额外权限，请停下并说明。";
                let draft = self.chat.input.text();
                if !draft.ends_with(guidance) {
                    let text = if draft.is_empty() {
                        guidance.to_owned()
                    } else {
                        format!("{draft}\n{guidance}")
                    };
                    self.chat.input.set(text);
                }
            }
            "/new" => self.open_chat(),
            "/bottom" => self.chat.follow = true,
            "/details" => {
                self.details = !self.details;
                self.show_thinking = self.details;
            }
            "/help" => {
                let mut help = ACTIONS
                    .iter()
                    .map(|a| format!("{}  {}  {}", a.name, a.label, a.shortcut))
                    .collect::<Vec<_>>()
                    .join("\n");
                help.push_str("\nCtrl+T 展开/收起思考 · Ctrl+P 命令面板 · Tab 补全 · Ctrl+J 换行 · ↑↓ 输入历史\nPgUp/PgDn 滚动 · Ctrl+C 中断输出 · Esc 返回任务列表");
                self.chat_notice(help);
            }
            _ => self.chat_notice(format!("未知命令 {command}，输入 /help 查看")),
        }
    }

    fn chat_notice(&mut self, text: String) {
        self.chat.follow = true;
        self.chat.msgs.push(ChatMsg {
            role: Role::System,
            text,
            ..Default::default()
        });
    }

    fn complete_id(&mut self) {
        let input = self.chat.input.text();
        if input == self.chat.tab_last && !self.chat.tab_cands.is_empty() {
            self.chat.tab_idx = (self.chat.tab_idx + 1) % self.chat.tab_cands.len();
        } else {
            let Some((cmd, arg)) = input.split_once(' ') else {
                return;
            };
            if !matches!(cmd, "/sessions" | "/resume") {
                return;
            }
            let arg = arg.trim();
            self.chat.tab_cands = session::session_ids(0)
                .into_iter()
                .filter(|id| {
                    id.starts_with(arg)
                        || id
                            .strip_prefix("session-")
                            .is_some_and(|s| s.starts_with(arg))
                })
                .map(|id| format!("{cmd} {id} "))
                .collect();
            self.chat.tab_idx = 0;
        }
        if let Some(candidate) = self.chat.tab_cands.get(self.chat.tab_idx) {
            self.chat.input.set(candidate.clone());
            self.chat.tab_last.clone_from(candidate);
        }
    }

    fn active_cwd(&self) -> PathBuf {
        match (&self.chat.cwd, self.view) {
            (Some(cwd), View::Chat) => cwd.clone(),
            _ => std::env::current_dir().unwrap_or_default(),
        }
    }

    fn open_resume(&mut self) {
        self.palette = Palette::default();
        self.picker = SessionPicker::open(self.view == View::List, self.active_cwd());
        self.view = View::Resume;
    }

    fn close_resume(&mut self) {
        self.view = if self.picker.from_list {
            View::List
        } else {
            View::Chat
        };
        self.picker = SessionPicker::default();
    }

    fn save_draft(&mut self) {
        if let Some(id) = &self.chat.session_id {
            if self.chat.input.text().is_empty() && self.chat.queue.is_empty() {
                self.drafts.remove(id);
            } else {
                self.drafts.insert(
                    id.clone(),
                    (
                        std::mem::take(&mut self.chat.input),
                        std::mem::take(&mut self.chat.queue),
                    ),
                );
            }
        }
    }

    fn restore(&mut self, s: SessionInfo) -> Result<(), String> {
        if s.cwd.is_empty() {
            return Err("无法读取会话头或缺少原工作目录".into());
        }
        let cwd = PathBuf::from(&s.cwd);
        if !cwd.is_absolute() || !cwd.is_dir() {
            return Err(format!("原工作目录不可用，无法续聊：{}", s.cwd));
        }
        let (msgs, context) = session::load_chat(&s.path)?;
        self.pending_pin = None;
        self.save_draft();
        let (input, queue) = self.drafts.remove(&s.id).unwrap_or_default();
        self.chat = ChatState {
            cwd: Some(cwd),
            input,
            queue,
            context,
            session_id: Some(s.id),
            msgs,
            follow: true,
            ..Default::default()
        };
        self.picker = SessionPicker::default();
        self.view = View::Chat;
        Ok(())
    }
}

// ---------- 聊天后台线程 ----------

#[derive(Default)]
struct Turn {
    child: Option<Child>,
    cancelled: bool,
}

fn spawn_chat_turn(
    tx: Sender<ChatEvent>,
    text: String,
    session_id: Option<String>,
    cwd: Option<PathBuf>,
    child_slot: Arc<Mutex<Turn>>,
) {
    std::thread::spawn(move || {
        let mut cmd = Command::new("dsh");
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        cmd.args(["--profile", "orchestra", "--json"]);
        if let Some(mode) = std::env::var_os("DSH_PERMISSION_MODE") {
            cmd.arg("--permission-mode").arg(mode);
        }
        if let Some(id) = &session_id {
            cmd.args(["--session-id", id]);
        }
        cmd.arg("-");
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(ChatEvent::Error(e.to_string()));
                let _ = tx.send(ChatEvent::Done);
                return;
            }
        };
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        {
            let mut slot = child_slot.lock().unwrap();
            if slot.cancelled {
                let _ = child.kill();
            }
            slot.child = Some(child);
        }
        let mut reported = false;

        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(text.as_bytes());
            // stdin 在此 drop，关闭输入
        }
        let mut new_id = None;
        if let Some(stdout) = stdout {
            let mut checked_window = false;
            let reader = BufReader::new(stdout);
            for line in reader.lines().map_while(Result::ok) {
                let event = parse_chat_line(&line);
                match &event {
                    ChatEvent::Session(id) if session_id.is_none() => new_id = Some(id.clone()),
                    ChatEvent::Usage(_) if new_id.is_some() && !checked_window => {
                        checked_window = true;
                        if let Some(limit) = session::initial_window(new_id.as_deref().unwrap()) {
                            let _ = tx.send(ChatEvent::Window(limit));
                            new_id = None;
                        }
                    }
                    _ => {}
                }
                reported |= matches!(event, ChatEvent::Error(_));
                if tx.send(event).is_err() {
                    break;
                }
            }
        }
        let child = child_slot.lock().unwrap().child.take();
        if let Some(mut child) = child {
            let status = child.wait();
            if !reported && !child_slot.lock().unwrap().cancelled {
                let message = match status {
                    Ok(status) if status.success() => None,
                    Ok(status) => Some(format!("dsh 退出：{status}")),
                    Err(error) => Some(error.to_string()),
                };
                if let Some(message) = message {
                    let _ = tx.send(ChatEvent::Error(message));
                }
            }
        }
        if let Some(id) = new_id
            && let Some(limit) = session::initial_window(&id)
        {
            let _ = tx.send(ChatEvent::Window(limit));
        }
        let _ = tx.send(ChatEvent::Done);
    });
}

#[derive(serde::Deserialize)]
struct ChatLine {
    #[serde(default)]
    usage: serde_json::Value,
    #[serde(rename = "callId", default)]
    call_id: String,
    #[serde(default)]
    error: serde_json::Value,
    #[serde(default)]
    status: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    reason: serde_json::Value,
    #[serde(rename = "type", default)]
    typ: String,
    #[serde(default)]
    text: String,
    #[serde(rename = "sessionId", default)]
    session_id: Option<String>,
    #[serde(default)]
    tool: String,
    #[serde(default)]
    input: Option<serde_json::Value>,
    #[serde(default)]
    result: Option<serde_json::Value>,
}

fn raw_to_str(v: &Option<serde_json::Value>) -> String {
    match v {
        None => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn tool_warning(name: &str, code: &str, result: &str) -> String {
    let explanation = match code {
        "JOB_NOT_FOUND" => {
            "当前进程找不到该作业，旧作业不能跨进程恢复。可用 /recover 起草续聊消息。".into()
        }
        "SANDBOX_ESCALATION_UNAVAILABLE" => {
            "该操作需要审批，当前模式没有审批通道，操作未获授权。".into()
        }
        _ if result.trim().is_empty() => "调用失败，输入 /details 查看记录".into(),
        _ => truncate(first_line(result), 120),
    };
    format!("{name} · {code} · {explanation}")
}

fn parse_chat_line(line: &str) -> ChatEvent {
    let e: ChatLine = match serde_json::from_str(line) {
        Ok(e) => e,
        Err(_) => return ChatEvent::Error("无法解析事件".into()),
    };
    match e.typ.as_str() {
        "status" => e.usage["totalTokens"]
            .as_u64()
            .map(ChatEvent::Usage)
            .unwrap_or(ChatEvent::Ignore),
        "error" => ChatEvent::Error(e.message),
        "session" => ChatEvent::Session(e.session_id.unwrap_or_default()),
        "thinking" => ChatEvent::Thinking(e.text),
        "text" => ChatEvent::Text(e.text),
        "tool_call" => ChatEvent::Tool {
            call_id: e.call_id,
            tool: e.tool,
            input: raw_to_str(&e.input),
        },
        "tool_result" => ChatEvent::ToolResult {
            call_id: e.call_id,
            result: raw_to_str(&e.result),
            failure: (e.status == "error")
                .then(|| e.error["code"].as_str().unwrap_or("TOOL_ERROR").to_owned()),
        },
        "final" if e.reason["kind"] == "error" => {
            let error = &e.reason["error"];
            let message = error["message"].as_str().unwrap_or("请求失败");
            let detail = match error["code"].as_str() {
                Some("QUOTA")
                    if error["status"] == 402
                        || message
                            .to_ascii_lowercase()
                            .contains("insufficient balance") =>
                {
                    format!("QUOTA: API 账户余额不足，请检查当前 API Key 所属账户的余额。{message}")
                }
                Some(code) => format!("{code}: {message}"),
                None => message.to_owned(),
            };
            ChatEvent::Error(detail)
        }
        "final" if e.reason["kind"].as_str().is_some_and(|s| s != "completed") => {
            ChatEvent::Error(format!(
                "本轮未完成 · {}",
                e.reason["kind"].as_str().unwrap_or_default()
            ))
        }
        "final" => ChatEvent::Final(e.text),
        _ => ChatEvent::Ignore, // status 等进度事件忽略
    }
}

// ---------- 详情构造 ----------

fn job_detail(j: &Job) -> String {
    let mut s = String::new();
    let name = if j.title.trim().is_empty() {
        &j.name
    } else {
        &j.title
    };
    s.push_str(&format!("任务: {name}\n"));
    s.push_str(&format!("ID:   {}\n", j.id));
    s.push_str(&format!("状态: {}   后端: {}\n", j.status, j.backend));
    if let Some(b) = &j.batch {
        s.push_str(&format!("批次: {b} (#{})\n", j.index.unwrap_or(0)));
    }
    if !j.template.is_empty() {
        s.push_str(&format!("模板: {}\n", j.template));
    }
    s.push_str(&format!(
        "模型: {}\n",
        j.model
            .clone()
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| "默认".into())
    ));
    s.push_str(&format!("创建: {}\n", fmt_time(&j.created_at)));
    if let Some(t) = &j.started_at {
        s.push_str(&format!("开始: {}\n", fmt_time(t)));
    }
    if let Some(t) = &j.ended_at {
        s.push_str(&format!("结束: {}\n", fmt_time(t)));
    }
    if let Some(d) = job_dur(j) {
        s.push_str(&format!("耗时: {d}\n"));
    }
    s.push_str(&format!(
        "进度: {} 步 / {} 工具调用\n",
        j.progress.steps, j.progress.tool_calls
    ));
    if let Some(t) = &j.progress.last_tool
        && !t.is_empty()
    {
        s.push_str(&format!("最后工具: {t}\n"));
    }
    s.push_str(&format!(
        "用量: 输入 {} · 输出 {} · 缓存读 {} tokens\n",
        j.usage.input_tokens, j.usage.output_tokens, j.usage.cache_read_tokens
    ));
    if let Some(c) = j.exit_code {
        s.push_str(&format!("退出码: {c}\n"));
    }
    if let Some(e) = &j.error
        && !e.is_empty()
    {
        s.push_str(&format!("错误: {e}\n"));
    }
    if !j.cwd.is_empty() {
        s.push_str(&format!("目录: {}\n", j.cwd));
    }
    if !j.prompt.is_empty() {
        s.push_str("\n── 任务指令 ──\n");
        s.push_str(&j.prompt);
    }
    s
}

fn batch_detail(b: &Batch) -> String {
    let mut s = String::new();
    s.push_str(&format!("批次: {}\n", b.name));
    s.push_str(&format!("ID:   {}\n", b.id));
    s.push_str(&format!("状态: {}\n", b.status));
    s.push_str(&format!(
        "总数: {}   计数: {}\n",
        batch_total(b),
        batch_counts(b)
    ));
    s.push_str(&format!("根目录: {}\n", b.root));
    s.push_str(&format!("创建: {}\n", fmt_time(&b.created_at)));
    if let Ok(st) = dsho::run_json::<dsho::BatchStatusResp>(&["status", &b.id, "--json"]) {
        s.push_str("\n── 子任务 ──\n");
        for j in &st.jobs {
            let name = if j.name.trim().is_empty() {
                &j.title
            } else {
                &j.name
            };
            s.push_str(&format!(
                "  {:<10} #{:<2} {}\n",
                j.status,
                j.index.unwrap_or(0),
                name
            ));
        }
    }
    s
}

fn batch_total(b: &Batch) -> i64 {
    if b.total > 0 {
        return b.total;
    }
    b.counts.values().sum()
}

fn batch_counts(b: &Batch) -> String {
    if b.counts.is_empty() {
        return format!("共{}", batch_total(b));
    }
    let mut keys: Vec<&String> = b.counts.keys().collect();
    keys.sort();
    let parts: Vec<String> = keys
        .into_iter()
        .filter(|k| b.counts[*k] > 0)
        .map(|k| format!("{k}:{}", b.counts[k]))
        .collect();
    if parts.is_empty() {
        format!("共{}", batch_total(b))
    } else {
        parts.join(" ")
    }
}

fn row_kind_name(k: RowKind) -> &'static str {
    match k {
        RowKind::Run => "run",
        RowKind::Job => "job",
        RowKind::Batch => "batch",
    }
}

// ---------- 工具函数 ----------

pub fn job_dur(j: &Job) -> Option<String> {
    if let Some(ms) = j.duration_ms {
        return Some(fmt_dur_ms(ms));
    }
    if (j.status == "running" || j.status == "pending") && j.started_at.is_some() {
        // 简化：有 started_at 但不解析时间，跳过实时时长
    }
    None
}

pub fn fmt_dur_ms(ms: i64) -> String {
    if ms < 0 {
        return "0s".into();
    }
    let secs = ms / 1000;
    if secs < 60 {
        return format!("{secs}s");
    }
    if secs < 3600 {
        return format!("{}m{:02}s", secs / 60, secs % 60);
    }
    if secs < 86400 {
        return format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60);
    }
    format!("{}d{:02}h", secs / 86400, (secs % 86400) / 3600)
}

/// RFC3339 字符串简化为 "YYYY-MM-DD HH:MM:SS"（不依赖 chrono，按 UTC 展示）。
pub fn fmt_time(s: &str) -> String {
    if s.is_empty() {
        return "-".into();
    }
    // 形如 "2026-12-29T02:07:36.714Z"
    let mut out = s.to_string();
    if let Some(i) = out.find('.') {
        out.truncate(i);
    }
    if let Some(i) = out.find('Z') {
        out.truncate(i);
    }
    out.replace('T', " ")
}

pub fn rel_time(t: &SystemTime) -> String {
    let Ok(d) = t.elapsed() else {
        return String::new();
    };
    if d < Duration::from_secs(60) {
        return "刚刚".into();
    }
    let secs = d.as_secs();
    if secs < 3600 {
        return format!("{}分钟前", secs / 60);
    }
    if secs < 86400 {
        return format!("{}小时前", secs / 3600);
    }
    format!("{}天前", secs / 86400)
}

pub fn human_bytes(n: i64) -> String {
    if n >= 1 << 30 {
        format!("{:.1} GB", n as f64 / (1 << 30) as f64)
    } else if n >= 1 << 20 {
        format!("{:.1} MB", n as f64 / (1 << 20) as f64)
    } else if n >= 1 << 10 {
        format!("{:.1} KB", n as f64 / (1 << 10) as f64)
    } else {
        format!("{n} B")
    }
}

pub fn truncate(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

pub fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or("").trim()
}

pub fn short_id(id: &str) -> String {
    id.strip_prefix("session-")
        .unwrap_or(id)
        .chars()
        .take(12)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_control_and_pause() {
        let mut app = App::new(std::sync::mpsc::channel().0);
        app.chat.busy = true;
        app.chat.session_id = Some("test".into());
        for input in ["第一条", "第二条\n继续", "第三条", "/queue 2", "/new"] {
            app.chat.input.set(input.into());
            app.edit_chat(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        }
        assert_eq!(app.chat.input.text(), "/new");
        assert_eq!(app.chat.queue, ["第一条", "第三条"]);
        app.on_chat_event(ChatEvent::Error("failed".into()));
        app.on_chat_event(ChatEvent::Done);
        assert!(!app.chat.busy);
        assert_eq!(app.chat.queue.len(), 2);
        app.run_slash("/queue clear");
        assert!(app.chat.queue.is_empty());
    }

    #[test]
    fn context_updates_and_resets() {
        let mut app = App::new(std::sync::mpsc::channel().0);
        app.on_chat_event(ChatEvent::Window(1000));
        app.on_chat_event(parse_chat_line(
            r#"{"type":"status","phase":"step_end","usage":{"totalTokens":410}}"#,
        ));
        assert_eq!(app.chat.context.used, Some(410));
        app.open_chat();
        assert!(app.chat.context.used.is_none() && app.chat.context.limit.is_none());
    }

    #[test]
    fn project_chat_pins_only_initial_session() {
        let dir = std::env::temp_dir().join(format!("dshtui-chat-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("pin");
        let mut app = App::new(std::sync::mpsc::channel().0);
        app.project_chat(path.clone()).unwrap();
        app.on_chat_event(ChatEvent::Session("main".into()));
        app.open_chat();
        app.on_chat_event(ChatEvent::Session("other".into()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "main");
        std::fs::remove_file(&path).unwrap();
        app.project_chat(path.clone()).unwrap();
        app.open_chat();
        app.on_chat_event(ChatEvent::Session("temporary".into()));
        assert!(!path.exists());
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn parallel_tool_failure_is_not_a_failed_turn() {
        let mut app = App::new(std::sync::mpsc::channel().0);
        app.chat.busy = true;
        for line in [
            r#"{"type":"tool_call","tool":"job_output","callId":"a"}"#,
            r#"{"type":"tool_call","tool":"bash","callId":"b"}"#,
            r#"{"type":"tool_result","callId":"a","status":"error","error":{"code":"JOB_NOT_FOUND"},"result":"Error: unknown job old-id"}"#,
        ] {
            app.on_chat_event(parse_chat_line(line));
        }
        assert!(app.chat.busy);
        assert_eq!(
            app.chat.running_tools,
            [("b".to_owned(), "bash".to_owned())]
        );
        assert!(app.chat.warnings[0].starts_with("job_output · JOB_NOT_FOUND"));
        assert!(app.chat.tool_lines.last().unwrap().contains("old-id"));
        app.on_chat_event(parse_chat_line(
            r#"{"type":"tool_result","callId":"b","status":"completed","result":"ok"}"#,
        ));
        app.on_chat_event(parse_chat_line(
            r#"{"type":"final","reason":{"kind":"completed"},"text":"后续回复"}"#,
        ));
        app.on_chat_event(ChatEvent::Done);
        let msg = app.chat.msgs.last().unwrap();
        assert_eq!(msg.text, "后续回复");
        assert_eq!(msg.warnings.len(), 1);
        assert!(!msg.tools.iter().any(|line| line.starts_with("错误:")));
        assert!(!app.chat.busy);
    }

    #[test]
    fn approval_warning_does_not_suppress_a_real_turn_error() {
        let mut app = App::new(std::sync::mpsc::channel().0);
        app.on_chat_event(parse_chat_line(r#"{"type":"tool_result","status":"error","error":{"code":"SANDBOX_ESCALATION_UNAVAILABLE"}}"#));
        assert!(app.chat.warnings[0].contains("审批通道"));
        app.on_chat_event(parse_chat_line(
            r#"{"type":"final","reason":{"kind":"error","error":{"code":"QUOTA","status":402}}}"#,
        ));
        app.on_chat_event(ChatEvent::Done);
        let msg = app.chat.msgs.last().unwrap();
        assert!(msg.tools.last().unwrap().starts_with("错误: QUOTA"));
    }

    #[test]
    fn recovery_is_an_editable_draft_and_does_not_send() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut app = App::new(tx);
        app.chat.input.set("保留草稿".into());
        app.run_slash("/recover");
        let draft = app.chat.input.text().to_owned();
        assert!(draft.starts_with("保留草稿\n"));
        assert!(draft.contains("上一进程的作业 ID"));
        app.run_slash("/recover");
        assert_eq!(app.chat.input.text(), draft);
        assert!(!app.chat.busy && app.chat.msgs.is_empty() && rx.try_recv().is_err());
    }

    #[test]
    fn final_reports_quota_error_instead_of_empty_reply() {
        let line = r#"{"type":"final","reason":{"kind":"error","error":{"code":"QUOTA","message":"Insufficient Balance"}},"text":""}"#;
        assert!(
            matches!(parse_chat_line(line), ChatEvent::Error(s) if s.starts_with("QUOTA: API 账户余额不足") && s.contains("Insufficient Balance"))
        );
    }

    #[test]
    fn quota_without_balance_error_keeps_provider_message() {
        let line = r#"{"type":"final","reason":{"kind":"error","error":{"code":"QUOTA","status":429,"message":"Daily limit"}}}"#;
        assert!(matches!(parse_chat_line(line), ChatEvent::Error(s) if s == "QUOTA: Daily limit"));
    }

    #[test]
    fn final_preserves_reply() {
        assert!(
            matches!(parse_chat_line(r#"{"type":"final","text":"OK"}"#), ChatEvent::Final(s) if s == "OK")
        );
    }
}
