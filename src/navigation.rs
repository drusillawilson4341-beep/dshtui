//! 斜杠命令、命令面板和会话选择器。
use crate::session::{self, SessionInfo};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

pub struct Action {
    pub name: &'static str,
    pub label: &'static str,
    pub shortcut: &'static str,
}

pub const ACTIONS: &[Action] = &[
    Action {
        name: "/sessions",
        label: "搜索并恢复会话",
        shortcut: "Ctrl+O",
    },
    Action {
        name: "/new",
        label: "新建会话",
        shortcut: "Ctrl+X N",
    },
    Action {
        name: "/resume",
        label: "恢复会话，可附 ID",
        shortcut: "Ctrl+X L",
    },
    Action {
        name: "/queue",
        label: "查看等待任务",
        shortcut: "[序号|clear|run]",
    },
    Action {
        name: "/recover",
        label: "起草续聊消息，重新检查作业状态",
        shortcut: "",
    },
    Action {
        name: "/mmm",
        label: "预览 Markdown 文件或最近回复",
        shortcut: "/md [路径]",
    },
    Action {
        name: "/details",
        label: "展开或收起思考和工具记录",
        shortcut: "",
    },
    Action {
        name: "/bottom",
        label: "回到底部并跟随输出",
        shortcut: "Ctrl+End",
    },
    Action {
        name: "/help",
        label: "查看聊天快捷键",
        shortcut: "",
    },
];

#[derive(Default)]
pub struct Palette {
    pub from_list: bool,
    pub query: Option<String>, // Ctrl+P 独立搜索，不覆盖正在编辑的草稿
    pub selected: usize,
}

impl Palette {
    pub fn matches(&self, input: &str) -> Vec<&'static Action> {
        if let Some(query) = &self.query {
            let q = query.trim().to_lowercase();
            ACTIONS
                .iter()
                .filter(|a| a.name.contains(&q) || a.label.contains(&q))
                .collect()
        } else if input.starts_with('/') && !input.contains(char::is_whitespace) {
            ACTIONS
                .iter()
                .filter(|a| a.name.starts_with(input))
                .collect()
        } else {
            vec![]
        }
    }
}

#[derive(Default)]
pub struct SessionPicker {
    pub from_list: bool,
    pub query: String,
    pub local: bool,
    pub selected: usize,
    pub offset: usize,
    pub error: String,
    pub cwd: PathBuf,
    pub items: Vec<SessionInfo>,
    pub visible: Vec<usize>,
    pending: Option<Receiver<Vec<SessionInfo>>>,
}

impl SessionPicker {
    pub fn open(from_list: bool, cwd: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(session::list_sessions(0));
        });
        Self {
            from_list,
            cwd,
            pending: Some(rx),
            ..Self::default()
        }
    }

    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }

    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.pending else {
            return false;
        };
        match rx.try_recv() {
            Ok(items) => {
                self.items = items;
                self.filter();
            }
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => self.error = "读取会话列表失败".into(),
        }
        self.pending = None;
        true
    }

    pub fn filter(&mut self) {
        self.selected = 0;
        self.offset = 0;
        self.error.clear();
        let query = self.query.to_lowercase();
        self.visible = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                if self.local && Path::new(&s.cwd) != self.cwd {
                    return None;
                }
                let haystack = format!("{} {} {}", s.id, s.title, s.cwd).to_lowercase();
                query
                    .split_whitespace()
                    .all(|q| haystack.contains(q))
                    .then_some(i)
            })
            .collect();
    }

    pub fn step(&mut self, delta: isize) {
        self.error.clear();
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.visible.len().saturating_sub(1));
    }

    pub fn current(&self) -> Option<&SessionInfo> {
        self.visible.get(self.selected).map(|&i| &self.items[i])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_across_fields_and_directories() {
        let mut picker = SessionPicker {
            cwd: "/work".into(),
            ..Default::default()
        };
        for cwd in ["/work", "/work/other"] {
            picker.items.push(SessionInfo {
                cwd: cwd.into(),
                id: "session-ABCD".into(),
                title: "检查文档".into(),
                path: PathBuf::new(),
                created_at: None,
                mtime: None,
            });
        }
        picker.query = "abc 文档 work".into();
        picker.filter();
        assert_eq!(picker.visible, vec![0, 1]);
        picker.local = true;
        picker.filter();
        assert_eq!(picker.visible, vec![0]);
        picker.query = "xyz".into();
        picker.filter();
        picker.step(10);
        assert!(picker.current().is_none());
    }
}
