//! 新任务和聊天共用的多行输入框。
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Frame, layout::Rect, text::Line};
use std::{cell::Cell, collections::VecDeque};
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub struct Editor {
    text: String,
    // 字节偏移，始终落在扩展字素簇边界上。
    cursor: usize,
    last_width: Cell<u16>,
    goal_column: Option<u16>,
}

struct Row<'a> {
    start: usize,
    text: &'a str,
    cursor: Option<u16>,
}

fn cells(g: &str) -> usize {
    if g == "\t" { 2 } else { g.width() }
}

fn normalize(mut text: String) -> String {
    if text.contains('\r') {
        text = text.replace("\r\n", "\n").replace('\r', "\n");
    }
    text.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    text
}

impl Editor {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn set(&mut self, text: String) {
        self.text = normalize(text);
        self.cursor = self.text.len();
        self.goal_column = None;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.goal_column = None;
    }

    pub fn paste(&mut self, text: &str) {
        self.replace(self.cursor, self.cursor, &normalize(text.to_owned()));
    }

    fn previous(&self) -> usize {
        self.text[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.text[self.cursor..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    fn replace(&mut self, start: usize, end: usize, s: &str) {
        self.goal_column = None;
        self.text.replace_range(start..end, s);
        self.cursor = start + s.len();
        // 在两个 emoji 之间插入连接符等操作会合并原先独立的字素。
        let mut boundary = GraphemeCursor::new(self.cursor, self.text.len(), true);
        if !boundary.is_boundary(&self.text, 0).unwrap() {
            self.cursor = boundary
                .next_boundary(&self.text, 0)
                .unwrap()
                .unwrap_or(self.text.len());
        }
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i)
    }

    fn delete_word(&mut self) {
        let mut start = self.cursor;
        let mut in_word = false;
        for (i, g) in self.text[..self.cursor].grapheme_indices(true).rev() {
            let space = g.trim().is_empty();
            if in_word && space {
                break;
            }
            in_word |= !space;
            start = i;
        }
        self.replace(start, self.cursor, "");
    }

    fn vertical_target(&self, down: bool) -> Option<(usize, u16)> {
        let width = self.last_width.get();
        let mut rows = self.rows(if width == 0 { u16::MAX } else { width });
        let mut previous = None;
        while let Some(row) = rows.next() {
            let Some(col) = row.cursor else {
                previous = Some(row);
                continue;
            };
            let target = if down { rows.next()? } else { previous? };
            let goal = self.goal_column.unwrap_or(col);
            let mut remaining = goal as usize;
            let mut pos = target.start;
            let end = pos + target.text.len();
            let soft_wrap = self.text.as_bytes().get(end).is_some_and(|&c| c != b'\n');
            for g in target.text.graphemes(true) {
                // 软换行的行尾位置属于下一显示行。
                if cells(g) > remaining || (soft_wrap && pos + g.len() == end) {
                    break;
                }
                remaining -= cells(g);
                pos += g.len();
            }
            return Some((pos, goal));
        }
        None
    }

    /// 返回 false 时按键由外层处理（提交、历史、命令等）。
    pub fn handle(&mut self, key: KeyEvent) -> bool {
        use KeyCode::*;
        const CTRL: KeyModifiers = KeyModifiers::CONTROL;
        if key.modifiers.is_empty() && matches!(key.code, Up | Down) {
            if let Some((pos, goal)) = self.vertical_target(key.code == Down) {
                self.cursor = pos;
                self.goal_column = Some(goal);
                return true;
            }
            return false;
        }
        self.goal_column = None;
        match (key.modifiers, key.code) {
            (CTRL, Char('j')) | (KeyModifiers::SHIFT | KeyModifiers::ALT | CTRL, Enter) => {
                self.replace(self.cursor, self.cursor, "\n")
            }
            (CTRL, Char('a')) | (_, Home) => self.cursor = self.line_start(),
            (CTRL, Char('e')) | (_, End) => self.cursor = self.line_end(),
            (CTRL, Char('u')) => self.replace(self.line_start(), self.cursor, ""),
            (CTRL, Char('k')) => self.replace(self.cursor, self.line_end(), ""),
            (CTRL, Char('w')) => self.delete_word(),
            (CTRL, Char('b')) | (_, Left) => self.cursor = self.previous(),
            (CTRL, Char('f')) | (_, Right) => self.cursor = self.next(),
            (CTRL, Char('h')) | (_, Backspace) => self.replace(self.previous(), self.cursor, ""),
            (CTRL, Char('d')) | (_, Delete) => self.replace(self.cursor, self.next(), ""),
            (KeyModifiers::NONE | KeyModifiers::SHIFT, Char(c)) if !c.is_control() => {
                self.replace(self.cursor, self.cursor, c.encode_utf8(&mut [0; 4]))
            }
            _ => return false,
        }
        true
    }

    // 每个显示行借用原文，仅含光标的那一行带有列号。保留缩进及末尾空行。
    fn rows(&self, width: u16) -> impl Iterator<Item = Row<'_>> {
        let width = usize::from(width.max(1));
        let mut input = self.text.grapheme_indices(true).peekable();
        let mut start = 0;
        let mut done = false;
        std::iter::from_fn(move || {
            if done {
                return None;
            }
            let from = start;
            let mut col = 0;
            let mut cursor = None;
            let end = loop {
                let Some(&(i, g)) = input.peek() else {
                    start = self.text.len();
                    done = col < width;
                    if done && self.cursor == start {
                        cursor = Some(col as u16);
                    }
                    break start;
                };
                let cells = cells(g);
                if col > 0 && col + cells > width && g != "\n" {
                    start = i;
                    break i;
                }
                if self.cursor == i {
                    cursor = Some(col.min(width - 1) as u16);
                }
                input.next();
                if g == "\n" {
                    start = i + 1;
                    break i;
                }
                col += cells;
            };
            Some(Row {
                start: from,
                text: &self.text[from..end],
                cursor,
            })
        })
    }

    pub fn height(&self, width: u16) -> u16 {
        self.rows(width).take(6).count() as u16
    }

    pub fn render(&self, f: &mut Frame, area: Rect) {
        if area.is_empty() {
            return;
        }
        self.last_width.set(area.width);
        let mut visible = VecDeque::with_capacity(area.height as usize);
        let mut cursor = None;
        for row in self.rows(area.width) {
            if visible.len() == area.height as usize {
                if cursor.is_some() {
                    break;
                }
                visible.pop_front();
            }
            if let Some(x) = row.cursor {
                cursor = Some((area.x + x, area.y + visible.len() as u16));
            }
            visible.push_back(row.text);
        }
        for (row, rect) in visible.into_iter().zip(area.rows()) {
            f.render_widget(Line::from(row.replace('\t', "  ")), rect);
        }
        if let Some(pos) = cursor {
            f.set_cursor_position(pos);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyCode::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(Char(c), KeyModifiers::CONTROL)
    }

    #[test]
    fn edits_graphemes_after_joining_emoji() {
        let mut editor = Editor::default();
        editor.set("猫e\u{301}👩💻".into());
        editor.handle(key(Left));
        editor.handle(key(Char('\u{200d}')));
        editor.handle(key(Backspace));
        assert_eq!(editor.text(), "猫e\u{301}");
        editor.handle(key(Left));
        editor.handle(key(Delete));
        editor.handle(key(Home));
        editor.paste("小");
        assert_eq!(editor.text(), "小猫");
        editor.clear();
        assert_eq!(editor.cursor, 0);
    }

    #[test]
    fn multiline_paste_and_shortcuts_keep_submit_separate() {
        let mut editor = Editor::default();
        editor.paste("一\r\n二\r\t测试\0");
        assert_eq!(editor.text(), "一\n二\n\t测试");
        for k in [key(Enter), key(Tab), key(Esc), ctrl('p')] {
            assert!(!editor.handle(k));
        }
        for m in [
            KeyModifiers::ALT,
            KeyModifiers::SHIFT,
            KeyModifiers::CONTROL,
        ] {
            assert!(editor.handle(KeyEvent::new(Enter, m)));
        }
        assert!(editor.handle(ctrl('j')));
        assert_eq!(editor.text(), "一\n二\n\t测试\n\n\n\n");
        assert_eq!(editor.height(10), 6);
    }

    #[test]
    fn word_and_line_shortcuts() {
        let mut editor = Editor::default();
        editor.paste("第一行\n测试 cat  ");
        editor.handle(ctrl('w'));
        assert_eq!(editor.text(), "第一行\n测试 ");
        editor.handle(ctrl('a'));
        editor.handle(key(Right));
        editor.handle(ctrl('u'));
        assert_eq!(editor.text(), "第一行\n试 ");
        editor.handle(ctrl('e'));
        editor.handle(key(Left));
        editor.handle(ctrl('k'));
        assert_eq!(editor.text(), "第一行\n试");
    }

    #[test]
    fn vertical_navigation_preserves_column_and_yields_at_history_boundaries() {
        let mut editor = Editor::default();
        editor.paste("中文内容\na\n1234");
        assert!(editor.handle(key(Up)));
        assert_eq!(&editor.text()[editor.cursor..], "\n1234");
        assert!(editor.handle(key(Up)));
        assert_eq!(&editor.text()[..editor.cursor], "中文");
        assert!(!editor.handle(key(Up)));
        assert!(editor.handle(key(Down)));
        assert!(editor.handle(key(Down)));
        assert!(!editor.handle(key(Down)));
        assert_eq!(editor.cursor, editor.text().len());
    }

    #[test]
    fn wrapped_rows_follow_cursor_in_a_short_viewport() {
        let mut editor = Editor::default();
        editor.paste("abc中12");
        let mut terminal = Terminal::new(TestBackend::new(8, 3)).unwrap();
        let area = Rect::new(2, 1, 4, 2);
        assert_eq!(editor.height(area.width), 3);
        terminal.draw(|f| editor.render(f, area)).unwrap();
        assert_eq!(terminal.get_cursor_position().unwrap(), (2, 2).into());
        assert_eq!(terminal.backend().buffer()[(2, 1)].symbol(), "中");
        assert!(editor.handle(key(Up)));
        assert!(editor.handle(key(Up)));
        assert_eq!(editor.cursor, 0);
        terminal.draw(|f| editor.render(f, area)).unwrap();
        assert_eq!(terminal.get_cursor_position().unwrap(), (2, 1).into());
        assert_eq!(terminal.backend().buffer()[(2, 1)].symbol(), "a");
        assert!(editor.handle(key(Down)));
        assert!(editor.handle(key(Down)));
        assert_eq!(editor.cursor, editor.text().len());
    }
}
