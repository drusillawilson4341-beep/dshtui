//! 本地 Markdown 预览和聊天流渲染。
use crate::dsho::FilesResp;
use ansi_to_tui::IntoText;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::Text;
use ratatui::widgets::{Paragraph, Wrap};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant};

const MAX_FILE: u64 = 2 * 1024 * 1024;
const MAX_OUTPUT: u64 = 8 * 1024 * 1024;

fn markdown_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            ["md", "markdown", "mdx"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        })
}

fn read_file(path: &Path) -> Result<String, String> {
    if !markdown_path(path) {
        return Err("请选择 .md、.markdown 或 .mdx 文件".into());
    }
    let fail = |err| format!("无法读取 {} · {err}", path.display());
    let meta = fs::metadata(path).map_err(fail)?;
    if !meta.is_file() {
        return Err("无法读取，路径不是普通文件".into());
    }
    if meta.len() > MAX_FILE {
        return Err("文件超过 2 MiB，无法预览".into());
    }
    let mut s = String::new();
    fs::File::open(path)
        .map_err(fail)?
        .take(MAX_FILE + 1)
        .read_to_string(&mut s)
        .map_err(fail)?;
    if s.len() as u64 > MAX_FILE {
        return Err("文件超过 2 MiB，无法预览".into());
    }
    Ok(s)
}

// ratatui 只接收文本和 SGR 样式。不要让 mmm 对文档内路径调用图片工具。
fn text_input(input: &str) -> String {
    let mut text = String::with_capacity(input.len());
    let mut fenced = false;
    for line in input.lines() {
        if line.starts_with("```") {
            fenced = !fenced;
        }
        if line.starts_with("```mermaid") {
            text.push_str("```text");
        } else if !fenced && line.trim_start().starts_with("![") {
            text.push_str("图片 · ");
            text.push_str(&line.trim_start()[1..]);
        } else if !fenced && line.contains("<svg") {
            text.push_str(&line.replace("<svg", "&lt;svg"));
        } else {
            text.push_str(line);
        }
        text.push('\n');
    }
    text
}

struct RenderJob {
    result: Receiver<Result<Text<'static>, String>>,
    // 关闭预览或重载时，发送端随 RenderJob 释放，后台结束对应子进程。
    _lifetime: Sender<()>,
}

impl RenderJob {
    fn start(input: String) -> Self {
        let (tx, result) = mpsc::channel();
        let (lifetime, cancel) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(render_mmm(input, cancel));
        });
        Self {
            result,
            _lifetime: lifetime,
        }
    }
}

fn render_mmm(input: String, cancel: Receiver<()>) -> Result<Text<'static>, String> {
    let mut cmd = Command::new("mmm");
    if std::env::var_os("NO_COLOR").is_none_or(|s| s.is_empty()) {
        cmd.env("FORCE_COLOR", "3");
    }
    let mut child = cmd
        .env("npm_config_offline", "true")
        .env("npm_config_yes", "false")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => "未找到 mmm，请检查 PATH".to_string(),
            _ => format!("无法运行 mmm · {e}"),
        })?;
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let write = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
    let read = std::thread::spawn(move || {
        let mut output = Vec::new();
        stdout.take(MAX_OUTPUT + 1).read_to_end(&mut output)?;
        Ok::<_, std::io::Error>(output)
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let timed_out = start.elapsed() >= Duration::from_secs(20);
                if timed_out
                    || !matches!(
                        cancel.recv_timeout(Duration::from_millis(40)),
                        Err(RecvTimeoutError::Timeout)
                    )
                {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("mmm 已取消或超时".into());
                }
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("mmm 进程出错 · {err}"));
            }
        }
    };
    if !status.success() {
        return Err(format!("mmm 渲染失败 · {status}"));
    }
    write
        .join()
        .map_err(|_| "mmm 输入异常")?
        .map_err(|e| e.to_string())?;
    let bytes = read
        .join()
        .map_err(|_| "mmm 输出异常")?
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_OUTPUT {
        return Err("mmm 输出超过 8 MiB".into());
    }
    if bytes.is_empty() {
        return Err("mmm 未返回内容".into());
    }
    bytes
        .into_text()
        .map_err(|e| format!("无法解析 mmm 样式 · {e}"))
}

pub struct Document {
    pub title: String,
    pub source: String,
    pub rendered: Option<Paragraph<'static>>,
    pub raw: bool,
    pub error: String,
    pub scroll: u16,
    pub page: u16,
    path: Option<PathBuf>,
    pending: Option<RenderJob>,
}

impl Document {
    fn file(path: PathBuf) -> Result<Self, String> {
        let source = read_file(&path)?;
        Self::start(path.display().to_string(), source, Some(path))
    }

    fn start(title: String, mut source: String, path: Option<PathBuf>) -> Result<Self, String> {
        if source.len() as u64 > MAX_FILE {
            return Err("内容超过 2 MiB，无法预览".into());
        }
        source.retain(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t'));
        let source = source
            .trim_start_matches('\u{feff}')
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let pending = (!source.trim().is_empty()).then(|| RenderJob::start(text_input(&source)));
        Ok(Self {
            title,
            source,
            path,
            pending,
            rendered: None,
            raw: false,
            error: String::new(),
            scroll: 0,
            page: 10,
        })
    }

    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }

    fn poll(&mut self) -> bool {
        let Some(job) = &self.pending else {
            return false;
        };
        match job.result.try_recv() {
            Ok(Ok(text)) => self.rendered = Some(Paragraph::new(text).wrap(Wrap { trim: false })),
            Ok(Err(error)) => self.error = error,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => self.error = "mmm 渲染中断".into(),
        }
        self.pending = None;
        true
    }

    fn key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll = self.scroll.saturating_add(1),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(self.page),
            KeyCode::PageDown | KeyCode::Char(' ') => {
                self.scroll = self.scroll.saturating_add(self.page)
            }
            KeyCode::Home | KeyCode::Char('g') => self.scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.scroll = u16::MAX,
            KeyCode::Char('v') => self.raw = !self.raw,
            KeyCode::Char('r') => {
                let next = match &self.path {
                    Some(p) => Self::file(p.clone()),
                    None => Self::start(self.title.clone(), self.source.clone(), None),
                };
                match next {
                    Ok(mut doc) => {
                        doc.scroll = self.scroll;
                        *self = doc;
                    }
                    Err(error) => self.error = error,
                }
            }
            _ => {}
        }
    }
}

enum Target {
    Folder(PathBuf),
    File(PathBuf),
    Reply(String),
}

pub struct Entry {
    pub label: String,
    target: Target,
}

#[derive(Default)]
pub struct Browser {
    pub title: String,
    pub entries: Vec<Entry>,
    pub query: String,
    pub selected: usize,
    pub error: String,
}

impl Browser {
    fn directory(dir: &Path, reply: Option<String>) -> Result<Self, String> {
        let files = fs::read_dir(dir).map_err(|e| format!("无法读取 {} · {e}", dir.display()))?;
        let mut entries = Vec::new();
        for file in files.flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            let path = file.path();
            if markdown_path(&path) && path.is_file() {
                entries.push(Entry {
                    label: name,
                    target: Target::File(path),
                });
            } else if !name.starts_with('.') && path.is_dir() {
                entries.push(Entry {
                    label: format!("{name}/"),
                    target: Target::Folder(path),
                });
            }
        }
        entries.sort_by_key(|e| {
            (
                matches!(e.target, Target::Folder(_)),
                e.label.to_lowercase(),
            )
        });
        if let Some(parent) = dir.parent() {
            entries.push(Entry {
                label: "../".into(),
                target: Target::Folder(parent.to_owned()),
            });
        }
        if let Some(text) = reply {
            entries.insert(
                0,
                Entry {
                    label: "最近一条助手回复".into(),
                    target: Target::Reply(text),
                },
            );
        }
        Ok(Self {
            title: dir.display().to_string(),
            entries,
            ..Self::default()
        })
    }

    pub fn matches(&self) -> Vec<&Entry> {
        let query = self.query.to_lowercase();
        self.entries
            .iter()
            .filter(|e| query.is_empty() || e.label.to_lowercase().contains(&query))
            .collect()
    }

    fn step(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.matches().len().saturating_sub(1));
        self.error.clear();
    }
}

#[derive(Default)]
pub struct Markdown {
    pub browser: Option<Browser>,
    pub doc: Option<Document>,
}

impl Markdown {
    pub fn open(cwd: &Path, arg: &str, reply: Option<String>) -> Result<Self, String> {
        let arg = arg.trim();
        let arg = ['"', '\'']
            .into_iter()
            .find_map(|c| arg.strip_prefix(c)?.strip_suffix(c))
            .unwrap_or(arg);
        let path = if let Some(rest) = arg.strip_prefix("~/") {
            PathBuf::from(std::env::var_os("HOME").ok_or("未设置 HOME")?).join(rest)
        } else {
            cwd.join(arg)
        };
        if path.is_dir() {
            Ok(Self {
                browser: Some(Browser::directory(&path, reply)?),
                doc: None,
            })
        } else {
            Ok(Self {
                doc: Some(Document::file(path)?),
                browser: None,
            })
        }
    }

    pub fn result(text: String) -> Result<Self, String> {
        Ok(Self {
            doc: Some(Document::start("任务结果".into(), text, None)?),
            browser: None,
        })
    }

    pub fn files(result: FilesResp) -> Self {
        let mut b = Browser {
            title: "任务产出文件".into(),
            ..Default::default()
        };
        for job in result.jobs {
            for file in job.files {
                let path = Path::new(&job.cwd).join(file.path);
                let label = format!(
                    "{:>8}  {}",
                    crate::app::human_bytes(file.bytes),
                    path.display()
                );
                b.entries.push(Entry {
                    label,
                    target: Target::File(path),
                });
            }
        }
        Self {
            browser: Some(b),
            doc: None,
        }
    }

    pub fn poll(&mut self) -> bool {
        self.doc.as_mut().is_some_and(Document::poll)
    }

    pub fn paste(&mut self, text: &str) {
        if self.doc.is_none()
            && let Some(b) = &mut self.browser
        {
            b.query.extend(text.chars().filter(|c| !c.is_control()));
            b.selected = 0;
            b.error.clear();
        }
    }

    pub fn wheel(&mut self, dir: i16) {
        if let Some(doc) = &mut self.doc {
            doc.scroll = doc.scroll.saturating_add_signed(dir * 3);
        } else if let Some(b) = &mut self.browser {
            b.step(dir as isize * 3);
        }
    }

    /// 返回 true 时关闭整个预览，恢复底下的聊天或任务界面。
    pub fn key(&mut self, key: KeyEvent) -> bool {
        if key.code == KeyCode::Esc
            || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
            || (self.doc.is_some() && key.code == KeyCode::Char('q'))
        {
            return self.doc.take().is_none() || self.browser.is_none();
        }
        if let Some(doc) = &mut self.doc {
            doc.key(key.code);
        } else if let Some(b) = &mut self.browser {
            match key.code {
                KeyCode::Up => b.step(-1),
                KeyCode::Down => b.step(1),
                KeyCode::Home => b.step(isize::MIN),
                KeyCode::End => b.step(isize::MAX),
                KeyCode::PageUp => b.step(-10),
                KeyCode::PageDown => b.step(10),
                KeyCode::Backspace => {
                    b.query.pop();
                    b.selected = 0;
                    b.error.clear();
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    b.query.push(c);
                    b.selected = 0;
                    b.error.clear();
                }
                KeyCode::Enter => {
                    let Some(&entry) = b.matches().get(b.selected) else {
                        return false;
                    };
                    let next = match &entry.target {
                        Target::Folder(path) => {
                            match Browser::directory(path, None) {
                                Ok(next) => *b = next,
                                Err(e) => b.error = e,
                            }
                            return false;
                        }
                        Target::File(path) => Document::file(path.clone()),
                        Target::Reply(text) => {
                            Document::start(entry.label.clone(), text.clone(), None)
                        }
                    };
                    match next {
                        Ok(doc) => {
                            b.error.clear();
                            self.doc = Some(doc);
                        }
                        Err(e) => b.error = e,
                    }
                }
                _ => {}
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_stay_text_and_fenced_examples_survive() {
        let input = "![例](image.png)\n```md\n![图](demo.png)\n```\n```mermaid\ngraph LR\n```";
        let text = text_input(input);
        assert!(text.starts_with("图片 · [例](image.png)"));
        assert!(text.contains("```md\n![图](demo.png)\n```"));
        assert!(text.contains("```text\ngraph LR"));
    }

    #[test]
    fn paths_are_markdown_only_and_case_insensitive() {
        for path in ["说明.MD", "./NOTES.Markdown", "abc.mdx"] {
            assert!(markdown_path(Path::new(path)));
        }
        assert!(!markdown_path(Path::new("private.md.json")));
        assert!(read_file(Path::new("Cargo.toml")).is_err());
    }

    #[test]
    fn task_files_resolve_relative_to_job_and_keep_absolute_paths() {
        let jobs = serde_json::from_str(
            r#"{"jobs":[{"cwd":"/work","files":[{"path":"notes.md"},{"path":"/other/a.md"}]}]}"#,
        )
        .unwrap();
        let mut view = Markdown::files(jobs);
        view.paste("NOTES");
        let browser = view.browser.as_ref().unwrap();
        let matches = browser.matches();
        assert_eq!(matches.len(), 1);
        assert!(matches[0].label.ends_with("/work/notes.md"));
        assert!(browser.entries[1].label.ends_with("/other/a.md"));
    }

    #[test]
    fn empty_document_does_not_spawn_a_process() {
        let mut doc = Document::start("empty.md".into(), "\u{feff}\r\n".into(), None).unwrap();
        assert_eq!(doc.source, "\n");
        assert!(!doc.loading());
        doc.key(KeyCode::Up);
        assert_eq!(doc.scroll, 0);
    }
}

// 消息只追加，当前流在结束时使用同一索引。切换会话时随 ChatState 释放。
#[derive(Default)]
pub struct ChatMarkdown {
    pending: Option<(usize, String, RenderJob)>,
    cache: std::collections::HashMap<usize, (String, Option<Text<'static>>)>,
}

impl ChatMarkdown {
    pub fn poll(&mut self, msgs: &[crate::session::ChatMsg], stream: &str) -> bool {
        let mut changed = false;
        if let Some((_, _, job)) = &self.pending {
            let result = match job.result.try_recv() {
                Err(TryRecvError::Empty) => return false,
                Ok(Ok(text)) => Some(text),
                _ => None,
            };
            let (index, source, _) = self.pending.take().unwrap();
            let result = result.map(|mut text| {
                finish_chat(&mut text, &source);
                text
            });
            self.cache.insert(index, (source, result));
            changed = true;
        }
        // 同时只运行一个 mmm，跳过等待期间已经过时的中间版本。
        let history = msgs
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, m)| matches!(m.role, crate::session::Role::Assistant))
            .map(|(i, m)| (i, m.text.as_str()));
        for (i, source) in std::iter::once((msgs.len(), stream)).chain(history) {
            if source.is_empty()
                || source.len() > MAX_FILE as usize
                || self.cache.get(&i).is_some_and(|(old, _)| old == source)
                || source.trim().is_empty()
            {
                continue;
            }
            self.pending = Some((i, source.to_owned(), RenderJob::start(text_input(source))));
            break;
        }
        changed
    }

    pub fn lines<'a>(&self, index: usize, source: &'a str) -> Vec<ratatui::text::Line<'a>> {
        if let Some((prefix, Some(text))) = self.cache.get(&index)
            && let Some(rest) = source.strip_prefix(prefix)
            && (rest.is_empty() || prefix.ends_with('\n'))
            && !matches!(
                prefix.lines().last().map(str::trim),
                Some("*" | "**" | "* *" | "* **")
            )
        {
            let mut lines = text.lines.clone();
            while lines.last().is_some_and(|l| l.width() == 0) {
                lines.pop();
            }
            if !lines.is_empty() {
                lines.extend(immediate(rest, fenced_after(prefix)));
                return compact_items(lines);
            }
        }
        compact_items(immediate(source, None))
    }
}

fn compact_items(lines: Vec<Line<'_>>) -> Vec<Line<'_>> {
    let mut out = Vec::with_capacity(lines.len());
    let mut last_item = false;
    let mut blanks = 0;
    for line in lines {
        let plain = line.to_string();
        let body = plain.trim_start();
        if body.is_empty() {
            blanks += 1;
            out.push(line);
            continue;
        }
        let item = body.starts_with("• ");
        if item && last_item && blanks > 0 {
            out.truncate(out.len() - blanks);
        }
        last_item = item;
        blanks = 0;
        out.push(line);
    }
    out
}

use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

fn fence(line: &str) -> Option<&'static str> {
    ["```", "~~~"]
        .into_iter()
        .find(|s| line.trim_start().starts_with(s))
}
fn fenced_after(source: &str) -> Option<&'static str> {
    let mut active = None;
    for mark in source.lines().filter_map(fence) {
        if active.is_none() {
            active = Some(mark);
        } else if active == Some(mark) {
            active = None;
        }
    }
    active
}

// mmm 1.1.1 列表项不解析行内强调。只处理正文，保留反引号和代码块中的星号。
fn emphasis<'a>(mut s: &'a str, base: Style, out: &mut Vec<Span<'a>>) {
    let mut style = base;
    let mut open = 0;
    while let Some(i) = s.find(['*', '`', '\\']) {
        if i > 0 {
            out.push(Span::styled(&s[..i], style));
        }
        let prev = s[..i].chars().next_back();
        s = &s[i..];
        if s.starts_with('`') {
            let n = s.bytes().take_while(|b| *b == b'`').count();
            let end = s[n..].find(&s[..n]).map_or(s.len(), |i| i + n);
            out.push(Span::styled(
                &s[n..end],
                style.fg(ratatui::style::Color::Yellow),
            ));
            s = &s[(end + n).min(s.len())..];
            continue;
        }
        if s.starts_with('\\') {
            let end = s.char_indices().nth(2).map_or(s.len(), |(i, _)| i);
            out.push(Span::styled(&s[..end], style));
            s = &s[end..];
            continue;
        }
        let n = s.bytes().take_while(|b| *b == b'*').count();
        let rest = &s[n..];
        if open == n || (open == 2 && n == 1 && rest.is_empty()) {
            open = 0;
            style = base;
        } else if open == 0
            && n <= 3
            && !rest.starts_with(char::is_whitespace)
            && (n > 1 || prev.is_none_or(|c| !c.is_alphanumeric()) || rest.contains('*'))
            && !(prev.is_some_and(|c| c.is_alphanumeric())
                && rest.starts_with(|c: char| c.is_ascii_digit()))
        {
            open = n;
            if n >= 2 {
                style = style.add_modifier(Modifier::BOLD);
            }
            if n != 2 {
                style = style.add_modifier(Modifier::ITALIC);
            }
        } else {
            out.push(Span::styled(&s[..n], style));
        }
        s = rest;
    }
    if !s.is_empty() {
        out.push(Span::styled(s, style));
    }
}

fn immediate<'a>(source: &'a str, mut active: Option<&'static str>) -> Vec<Line<'a>> {
    source
        .lines()
        .map(|line| {
            if let Some(mark) = fence(line) {
                if active.is_none() {
                    active = Some(mark);
                } else if active == Some(mark) {
                    active = None;
                }
                return Line::raw(line);
            }
            if active.is_some() {
                return Line::raw(line);
            }
            let mut spans = Vec::new();
            let mut body = line;
            if let Some(rest) = line
                .trim_start()
                .strip_prefix("* ")
                .or_else(|| line.trim_start().strip_prefix("- "))
                .or_else(|| line.trim_start().strip_prefix("+ "))
            {
                spans.push(Span::raw(&line[..line.len() - rest.len() - 2]));
                spans.push(Span::raw("• "));
                body = rest;
            }
            emphasis(body, Style::default(), &mut spans);
            Line::from(spans)
        })
        .collect()
}

fn finish_chat(text: &mut Text<'static>, source: &str) {
    let mut code = std::collections::HashSet::new();
    let mut active = None;
    let mut lists = false;
    let mut literals = std::collections::HashSet::new();
    for line in source.lines() {
        if let Some(mark) = fence(line) {
            if active.is_none() {
                active = Some(mark);
            } else if active == Some(mark) {
                active = None;
            }
        } else if active.is_some() {
            code.insert(line.trim());
        } else {
            literals.extend(
                line.split('`')
                    .skip(1)
                    .step_by(2)
                    .filter(|s| s.contains('*')),
            );
            if ["* ", "- ", "+ "]
                .iter()
                .any(|p| line.trim_start().starts_with(p))
            {
                lists = true;
            }
        }
    }
    for line in &mut text.lines {
        let rendered = line.to_string();
        let body = rendered.trim();
        if (!body.contains(['*', '`'])) || code.contains(body) || literals.contains(body) {
            continue;
        }
        let bullet = lists && rendered.trim_start().starts_with("* ");
        let mut replace = bullet;
        for span in std::mem::take(&mut line.spans) {
            let mut s = span.content.as_ref();
            if replace && s.trim_start().starts_with("* ") {
                line.spans.push(Span::styled(
                    format!(
                        "{}• ",
                        s[..s.len() - s.trim_start().len()]
                            .strip_prefix("  ")
                            .unwrap_or("")
                    ),
                    span.style,
                ));
                s = &s.trim_start()[2..];
                replace = false;
            }
            let mut parts = Vec::new();
            if literals.contains(s) {
                line.spans.push(span);
                continue;
            }
            emphasis(s, span.style, &mut parts);
            line.spans.extend(
                parts
                    .into_iter()
                    .map(|p| Span::styled(p.content.into_owned(), p.style)),
            );
        }
    }
}

#[cfg(test)]
#[test]
fn partial_chat_emphasis_keeps_literal_stars() {
    let chat = ChatMarkdown::default();
    let show = |s: &str| {
        chat.lines(0, s)
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    };
    let input = "* **标题**：测试";
    for (i, _) in input.char_indices() {
        assert!(!show(&input[..i]).contains('*'), "{}", &input[..i]);
    }
    assert_eq!(show(input), "• 标题：测试");
    let literal = "a * b = 2*3\n`**raw**`\n```\n* **raw**\n```";
    assert_eq!(show(literal), literal.replace("`**raw**`", "**raw**"));
}
