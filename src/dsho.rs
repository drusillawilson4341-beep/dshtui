//! dsho CLI 的 JSON 数据模型与调用封装。
#![allow(dead_code)] // 镜像 dsho JSON，部分字段暂未使用

use serde::Deserialize;
use std::collections::HashMap;
use std::process::Command;

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    #[serde(default)]
    pub steps: i64,
    #[serde(default)]
    pub tool_calls: i64,
    #[serde(default)]
    pub last_tool: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub cache_read_tokens: i64,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub batch: Option<String>,
    #[serde(default)]
    pub index: Option<i64>,
    #[serde(default)]
    pub template: String,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub started_at: Option<String>,
    #[serde(default)]
    pub ended_at: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<i64>,
    #[serde(default)]
    pub progress: Progress,
    #[serde(default)]
    pub usage: Usage,
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Batch {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub counts: HashMap<String, i64>,
    #[serde(default)]
    pub total: i64,
    #[serde(default)]
    pub created_at: String,
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct StatusResp {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub web_ui: Option<serde_json::Value>,
    #[serde(default)]
    pub running: Vec<Job>,
    #[serde(default)]
    pub recent: Vec<Job>,
    #[serde(default)]
    pub batches: Vec<Batch>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ResultResp {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub result: Option<String>,
    #[serde(default)]
    pub job: Job,
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FilesResp {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub jobs: Vec<FilesJob>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FilesJob {
    #[serde(default)]
    pub job: String,
    #[serde(default)]
    pub cwd: String,
    #[serde(default)]
    pub files: Vec<FileEntry>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub bytes: i64,
    #[serde(default)]
    pub mtime: String,
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct LogsResp {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub job: String,
    #[serde(default)]
    pub lines: Vec<String>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct BatchStatusResp {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub batch: Batch,
    #[serde(default)]
    pub jobs: Vec<Job>,
}

/// 运行 dsho 并把 stdout 解析为 JSON。dsho 某些命令（如 result 对已取消任务）
/// 会输出合法 JSON 同时返回非零退出码，因此优先解析 stdout。
pub fn run_json<T: for<'de> Deserialize<'de>>(args: &[&str]) -> Result<T, String> {
    let out = Command::new("dsho")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if let Ok(v) = serde_json::from_slice::<T>(&out.stdout) {
        return Ok(v);
    }
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("exit status {}", out.status)
        } else {
            stderr
        });
    }
    Err("解析 dsho 输出失败（无有效 JSON）".into())
}

/// 运行 dsho 并把 stdout 当作纯文本返回（用于 cancel / run 等）。
pub fn run_text(args: &[&str]) -> Result<String, String> {
    let out = Command::new("dsho")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("exit status {}", out.status)
        } else {
            stderr
        });
    }
    Ok(text)
}

pub fn fetch_status() -> Result<StatusResp, String> {
    run_json(&["status", "--json"])
}

pub fn web_ui_string(v: &Option<serde_json::Value>) -> String {
    match v {
        None => "headless".to_string(),
        Some(serde_json::Value::Null) => "headless".to_string(),
        Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
        Some(serde_json::Value::Object(o)) => {
            if let Some(serde_json::Value::String(u)) = o.get("url")
                && !u.is_empty()
            {
                return u.clone();
            }
            "web".to_string()
        }
        _ => "web".to_string(),
    }
}
