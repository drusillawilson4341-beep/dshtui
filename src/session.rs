//! dsh 会话转录（session.v4.jsonl.zstd）的扫描与解析。
#![allow(dead_code)] // 镜像 dsh 转录事件，部分字段暂未使用

use serde::Deserialize;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const PREVIEW_BYTES: u64 = 64 * 1024;
const TITLE_CHARS: usize = 100;

#[derive(Clone, Debug, PartialEq, Default)]
pub enum Role {
    #[default]
    User,
    Assistant,
    System,
}

#[derive(Clone, Debug, Default)]
pub struct ChatMsg {
    pub role: Role,
    pub text: String,
    pub tools: Vec<String>,
    pub warnings: Vec<String>,
    pub thinking: String,
}

#[derive(Clone, Debug, Default)]
pub struct SessionInfo {
    pub id: String,
    pub path: PathBuf,
    pub cwd: String,
    pub title: String,
    pub created_at: Option<SystemTime>,
    pub mtime: Option<SystemTime>,
}

impl SessionInfo {
    pub fn updated_at(&self) -> Option<SystemTime> {
        self.mtime.or(self.created_at)
    }

    fn describe(mut self) -> Self {
        if let Ok(reader) = open_decoder(&self.path) {
            let mut preview = reader.take(PREVIEW_BYTES);
            if let Ok(header) = read_header(&mut preview) {
                self.created_at = header.created_at();
                self.cwd = header.cwd;
                self.title = first_prompt(preview);
            }
        }
        self
    }
}

fn session_root() -> Option<PathBuf> {
    let home = std::env::var_os("DSH_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".dsh")))?;
    Some(home.join("sessions"))
}

fn session_files() -> Vec<SessionInfo> {
    let mut out = Vec::new();
    let Some(root) = session_root() else {
        return out;
    };
    let Ok(cwd_dirs) = fs::read_dir(root) else {
        return out;
    };
    for cwd in cwd_dirs.flatten() {
        let Ok(sessions) = fs::read_dir(cwd.path()) else {
            continue;
        };
        for session in sessions.flatten() {
            let dir = session.path();
            // dsh 也有直接使用 UUID 的会话，续聊时保留存储的原始 ID。
            let Some(id) = dir.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if id.starts_with('.')
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            {
                continue;
            }
            let transcript = dir.join("session.v4.jsonl.zstd");
            let Ok(meta) = fs::metadata(&transcript) else {
                continue;
            };
            if meta.is_file() {
                out.push(SessionInfo {
                    id: id.to_owned(),
                    path: transcript,
                    mtime: meta.modified().ok(),
                    ..Default::default()
                });
            }
        }
    }
    out.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.id.cmp(&b.id)));
    out
}

fn open_decoder(path: &Path) -> Result<impl BufRead, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let dec = zstd::stream::read::Decoder::new(file).map_err(|e| e.to_string())?;
    Ok(BufReader::new(dec))
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct SessionHeader {
    #[serde(rename = "type")]
    kind: String,
    version: Option<u32>,
    id: Option<String>,
    cwd: String,
    created_at: u64,
    origin: Option<String>,
}

impl SessionHeader {
    fn created_at(&self) -> Option<SystemTime> {
        if self.created_at == 0 {
            return None;
        }
        SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(self.created_at))
    }
}

fn read_header(reader: &mut impl BufRead) -> Result<SessionHeader, String> {
    let mut line = String::new();
    reader
        .take(PREVIEW_BYTES)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let h: SessionHeader =
        serde_json::from_str(&line).map_err(|e| format!("无法读取会话头：{e}"))?;
    if !(h.kind == "session" || (h.kind.is_empty() && !h.cwd.is_empty())) {
        return Err("会话头格式不正确".into());
    }
    if h.version.is_some_and(|v| v != 4) {
        return Err("仅支持 dsh v4 会话".into());
    }
    Ok(h)
}

pub fn read_meta(path: &Path) -> (String, Option<SystemTime>) {
    open_decoder(path)
        .and_then(|mut reader| read_header(&mut reader))
        .map(|h| {
            let created = h.created_at();
            (h.cwd, created)
        })
        .unwrap_or_default()
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum Event {
    #[serde(rename = "request/context")]
    Context { data: serde_json::Value },
    #[serde(rename = "user/message")]
    User { data: Message },
    #[serde(rename = "assistant/message")]
    Assistant { data: AssistantMessage },
    #[serde(rename = "turn/start")]
    TurnStart,
    #[serde(rename = "job/settled")]
    JobSettled { data: Settled },
    #[serde(other)]
    Other,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Settled {
    job_id: String,
    status: String,
    cause: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    content: Vec<ContentBlock>,
    #[serde(default)]
    source: Option<Source>,
}

#[derive(Deserialize)]
struct Source {
    #[serde(default)]
    kind: String,
}

#[derive(Deserialize)]
struct AssistantMessage {
    #[serde(default)]
    usage: serde_json::Value,
    // v4 将助手回复嵌套在 data.message 中，也兼容扁平转录。
    message: Option<Message>,
    #[serde(default)]
    content: Vec<ContentBlock>,
}

#[derive(Deserialize)]
struct ContentBlock {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: String,
}

impl Event {
    fn into_message(self) -> Option<ChatMsg> {
        let (role, blocks) = match self {
            Self::User { data } => {
                // dsh 以用户消息的角色注入工作目录、指令和任务状态。
                if let Some(source) = data.source
                    && !source.kind.is_empty()
                    && source.kind != "user"
                {
                    return None;
                }
                (Role::User, data.content)
            }
            Self::Assistant { data } => (
                Role::Assistant,
                data.message.map_or(data.content, |m| m.content),
            ),
            _ => return None,
        };
        let text = blocks
            .into_iter()
            .filter(|b| b.kind == "text" && !b.text.is_empty())
            .map(|b| b.text)
            .collect::<Vec<_>>()
            .join("\n");
        (!text.trim().is_empty()).then_some(ChatMsg {
            role,
            text,
            ..Default::default()
        })
    }
}

/// 只在有限的解压前缀里找第一条真实用户输入，超长、截断时留空。
fn first_prompt(reader: impl BufRead) -> String {
    for line in reader.split(b'\n').map_while(Result::ok) {
        if let Ok(event @ Event::User { .. }) = serde_json::from_slice(&line)
            && let Some(message) = event.into_message()
        {
            let mut title = message
                .text
                .replace(char::is_control, " ")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if title.chars().count() > TITLE_CHARS {
                title = title.chars().take(TITLE_CHARS - 1).collect();
                title.push('…');
            }
            return title;
        }
    }
    String::new()
}

#[derive(Default)]
pub struct ContextUsage {
    pub used: Option<u64>,
    pub limit: Option<u64>,
}

fn window(data: &serde_json::Value) -> Option<u64> {
    data["contextWindow"].as_u64().filter(|n| *n > 0)
}

// 新会话的 JSON 流没有窗口大小，从转录开头读取，限制后台扫描量。
pub fn initial_window(id: &str) -> Option<u64> {
    let file = session_files().into_iter().find(|s| s.id == id)?;
    let reader = open_decoder(&file.path).ok()?;
    for line in std::io::Read::take(reader, 1024 * 1024)
        .lines()
        .map_while(Result::ok)
    {
        if let Ok(Event::Context { data }) = serde_json::from_str(&line) {
            return window(&data);
        }
    }
    None
}

pub fn load_history_checked(path: &Path) -> Result<Vec<ChatMsg>, String> {
    load_chat(path).map(|(msgs, _)| msgs)
}

/// 显式报告读取失败，调用者可保留原对话，避免把残缺的转录当作恢复成功。
pub fn load_chat(path: &Path) -> Result<(Vec<ChatMsg>, ContextUsage), String> {
    let mut usage = ContextUsage::default();
    let mut reader = open_decoder(path)?;
    let header = read_header(&mut reader)?;
    if path
        .file_name()
        .is_some_and(|n| n == "session.v4.jsonl.zstd")
        && let Some(id) = &header.id
        && let Some(folder) = path.parent().and_then(Path::file_name)
        && folder != std::ffi::OsStr::new(id)
    {
        return Err("会话头的 ID 与存储目录不一致".into());
    }
    if header.origin.as_deref() == Some("subagent") {
        return Err("子代理会话无法直接续聊".into());
    }
    let mut msgs = Vec::new();
    let mut stopped_jobs = Vec::new();
    for (i, line) in reader.split(b'\n').enumerate() {
        let line = line.map_err(|e| format!("读取会话失败：{e}"))?;
        if line.is_empty() {
            continue;
        }
        let event: Event = serde_json::from_slice(&line)
            .map_err(|e| format!("会话第 {} 行格式错误：{e}", i + 2))?;
        match event {
            Event::Context { data } => usage.limit = window(&data),
            Event::TurnStart => stopped_jobs.clear(),
            Event::JobSettled { data }
                if data.status == "killed" && data.cause.as_deref() == Some("teardown") =>
            {
                stopped_jobs.push(data.job_id);
            }
            other => {
                if let Event::Assistant { data } = &other
                    && let Some(total) = data.usage["totalTokens"].as_u64()
                {
                    usage.used = Some(total);
                }
                if let Some(message) = other.into_message() {
                    msgs.push(message);
                }
            }
        }
    }
    // 历史归档只能证明这些作业已终止，不能重建其进程或输出缓冲区。
    if !stopped_jobs.is_empty() {
        let count = stopped_jobs.len();
        let sample = stopped_jobs
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("、");
        msgs.push(ChatMsg {
            role: Role::System,
            text: format!(
                "上轮结束时已停止 {count} 个后台作业（{sample}）。可用 /recover 起草续聊消息。"
            ),
            ..Default::default()
        });
    }
    Ok((msgs, usage))
}

pub fn load_history(path: &Path) -> Vec<ChatMsg> {
    load_history_checked(path).unwrap_or_default()
}

/// 按修改时间倒序；limit 为 0 时列出全部。
pub fn list_sessions(limit: usize) -> Vec<SessionInfo> {
    session_files()
        .into_iter()
        .take(if limit == 0 { usize::MAX } else { limit })
        .map(SessionInfo::describe)
        .collect()
}

/// Tab 补全只需要文件名，无需解压。
pub fn session_ids(limit: usize) -> Vec<String> {
    session_files()
        .into_iter()
        .take(if limit == 0 { usize::MAX } else { limit })
        .map(|s| s.id)
        .collect()
}

pub fn resolve_session(arg: &str) -> Result<SessionInfo, String> {
    match_id(session_files(), arg).map(SessionInfo::describe)
}

fn match_id(files: Vec<SessionInfo>, arg: &str) -> Result<SessionInfo, String> {
    let arg = arg.trim();
    if arg.is_empty() || arg == "session-" {
        return Err("请输入会话 ID".into());
    }
    // 完整 ID 优先，只有省略了 session- 的输入才接受简写。
    let full = format!("session-{arg}");
    let mut candidates: Vec<_> = files
        .into_iter()
        .filter(|s| {
            s.id.starts_with(arg) || (!arg.starts_with("session-") && s.id.starts_with(&full))
        })
        .collect();
    for exact in [arg, full.as_str()] {
        if candidates.iter().any(|s| s.id == exact) {
            candidates.retain(|s| s.id == exact);
            break;
        }
    }
    match candidates.len() {
        0 => Err("未找到匹配的会话".into()),
        1 => Ok(candidates.remove(0)),
        _ => Err("会话 ID 不唯一，请输入更多字符或从会话列表选择".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Transcript(PathBuf);

    impl Transcript {
        fn new(data: &str) -> Self {
            static N: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "dshtui-{}-{}.jsonl.zstd",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            let mut file = File::create_new(&path).unwrap();
            let bytes = zstd::encode_all(data.as_bytes(), 1).unwrap();
            file.write_all(&bytes).unwrap();
            Self(path)
        }

        fn info(&self) -> SessionInfo {
            SessionInfo {
                path: self.0.clone(),
                ..Default::default()
            }
            .describe()
        }
    }

    impl Drop for Transcript {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    const HEADER: &str = r#"{"type":"session","version":4,"cwd":"/workspace","createdAt":12345}"#;

    #[test]
    fn restores_latest_context() {
        let f = Transcript::new(&format!(
            "{HEADER}\n{}",
            r#"{"type":"request/context","data":{"contextWindow":1000}}
{"type":"assistant/message","data":{"usage":{"totalTokens":800}}}
{"type":"assistant/message","data":{"usage":{"totalTokens":200}}}"#
        ));
        let (_, usage) = load_chat(&f.0).unwrap();
        assert_eq!((usage.used, usage.limit), (Some(200), Some(1000)));
    }

    #[test]
    fn preview_and_history_only_show_conversation_text() {
        let f = Transcript::new(&format!(
            "{HEADER}\n{}",
            r#"{"type":"system/message","data":{"content":[]}}
{"type":"user/message","data":{"source":{"kind":"runtime-context"},"content":[{"type":"text","text":"cwd=/workspace"}]}}
{"type":"user/message","data":{"source":{"kind":"user"},"content":[{"type":"text","text":"  你好\n  世界 "},{"type":"text","text":"下一行"}]}}
{"type":"assistant/message","data":{"message":{"content":[{"type":"reasoning","text":"hidden"},{"type":"tool-call"}]}}}
{"type":"assistant/message","data":{"message":{"content":[{"type":"text","text":"v4 reply"}]}}}
{"type":"user/message","data":{"content":[{"type":"text","text":"next"}]}}
{"type":"assistant/message","data":{"content":[{"type":"text","text":"flat reply"}]}}"#
        ));
        let info = f.info();
        assert_eq!(info.title, "你好 世界 下一行");
        assert_eq!(info.cwd, "/workspace");
        assert_eq!(
            info.updated_at(),
            Some(SystemTime::UNIX_EPOCH + Duration::from_millis(12345))
        );
        let history = load_history_checked(&f.0).unwrap();
        assert_eq!(history.len(), 4);
        assert_eq!(history[0].text, "  你好\n  世界 \n下一行");
        assert_eq!(history[0].role, Role::User);
        assert_eq!(history[1].text, "v4 reply");
        assert_eq!(history[1].role, Role::Assistant);
        assert_eq!(history[3].text, "flat reply");
    }

    #[test]
    fn only_report_teardown_for_the_latest_turn() {
        let transcript = format!(
            r#"{HEADER}
{{"type":"turn/start"}}
{{"type":"job/settled","data":{{"jobId":"older","status":"killed","cause":"teardown"}}}}
{{"type":"turn/start"}}
{{"type":"job/settled","data":{{"jobId":"manual","status":"killed","cause":"kill"}}}}
{{"type":"turn/end","data":{{"reason":{{"kind":"completed"}}}}}}
{{"type":"job/settled","data":{{"jobId":"last","status":"killed","cause":"teardown"}}}}"#
        );
        let f = Transcript::new(&transcript);
        let msgs = load_history_checked(&f.0).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].role, Role::System);
        assert!(msgs[0].text.contains("last"));
        assert!(!msgs[0].text.contains("older") && !msgs[0].text.contains("manual"));
    }

    #[test]
    fn bounded_preview_does_not_limit_history() {
        let user = |s: String| {
            serde_json::json!({"type":"user/message","data":{"content":[{"type":"text","text":s}]}})
                .to_string()
        };
        let f = Transcript::new(&format!("{HEADER}\n{}", user("界".repeat(101))));
        let title = f.info().title;
        assert_eq!(title.chars().count(), TITLE_CHARS);
        assert!(title.ends_with('…'));

        let long = "界".repeat(PREVIEW_BYTES as usize);
        let f = Transcript::new(&format!("{HEADER}\n{}", user(long.clone())));
        assert!(f.info().title.is_empty());
        assert_eq!(load_history_checked(&f.0).unwrap()[0].text, long);
    }

    #[test]
    fn unreadable_or_ineligible_session_reports_error() {
        let f = Transcript::new(&format!("{HEADER}\n{{\"type\":\"other\"}}\n{{"));
        assert!(load_history_checked(&f.0).is_err());
        let path = f.0.clone();
        drop(f);
        assert!(load_history_checked(&path).is_err());
        let subagent =
            Transcript::new(r#"{"type":"session","origin":"subagent","cwd":"/workspace"}"#);
        assert!(load_history_checked(&subagent.0).is_err());
    }

    #[test]
    fn resolve_requires_exact_or_unambiguous_id_and_preserves_raw_ids() {
        let files: Vec<_> = [
            "session-abcd",
            "session-abc",
            "abcd1234-1234-1234-1234-123456789abc",
        ]
        .into_iter()
        .map(|id| SessionInfo {
            id: id.to_string(),
            ..Default::default()
        })
        .collect();
        let lookup = |arg| match_id(files.clone(), arg).map(|s| s.id);
        assert_eq!(lookup("abc").unwrap(), "session-abc");
        assert_eq!(lookup("session-abc").unwrap(), "session-abc");
        assert_eq!(lookup("abcd12").unwrap(), files[2].id);
        for arg in ["", "session-", "ab", "session-ab", "unknown"] {
            assert!(lookup(arg).is_err(), "{arg}");
        }
    }
}
