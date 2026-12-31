//! ratatui 渲染。
use crate::app::{App, ScrollKind, View, rel_time, short_id, truncate};
use crate::session::Role;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph, Wrap};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const DIM: Modifier = Modifier::DIM;

pub fn render(f: &mut Frame, app: &mut App) {
    if let Some(preview) = &mut app.markdown {
        render_markdown(f, preview);
        return;
    }
    match app.view {
        View::List => render_list(f, app),
        View::Scroll => render_scroll(f, app),
        View::Chat => render_chat(f, app),
        View::Resume => render_resume(f, app),
        View::Confirm => render_confirm(f, app),
        View::Input => render_input(f, app),
    }
}

// ---------- 通用 ----------

fn styled(s: &str, style: Style) -> Span<'static> {
    Span::styled(s.to_string(), style)
}

fn dim(s: &str) -> Span<'static> {
    styled(s, Style::default().add_modifier(DIM))
}

fn col(code: Color, s: &str) -> Span<'static> {
    styled(s, Style::default().fg(code))
}

fn status_color(status: &str) -> Color {
    match status {
        "running" | "done" => Color::Green,
        "failed" => Color::Red,
        "cancelled" => Color::DarkGray,
        "timeout" | "partial" => Color::Yellow,
        "lost" => Color::Magenta,
        _ => Color::Cyan,
    }
}

fn status_icon(status: &str) -> &'static str {
    match status {
        "running" => "●",
        "done" => "✓",
        "failed" => "✗",
        "cancelled" => "⊘",
        "timeout" => "⧗",
        "lost" => "?",
        "partial" => "◐",
        _ => "•",
    }
}

fn spin_icon(app: &App) -> &'static str {
    const FRAMES: [&str; 4] = ["●", "◐", "○", "◑"];
    FRAMES[app.spinner % 4]
}

fn width_of(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

fn truncate_width(s: &str, max: usize) -> String {
    if width_of(s) <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for ch in s.graphemes(true) {
        let cw = ch.width();
        if w + cw > max {
            break;
        }
        out.push_str(ch);
        w += cw;
    }
    out
}

fn sep_line() -> Line<'static> {
    Line::from(dim(
        "────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────────",
    ))
}

// ---------- 列表 ----------

fn build_list_items(app: &App, width: usize) -> (Vec<ListItem<'static>>, Vec<usize>) {
    let mut items: Vec<ListItem> = Vec::new();
    let mut flat_of_row: Vec<usize> = Vec::with_capacity(app.rows.len());

    if app.run_count > 0 {
        items.push(ListItem::new(dim("── 运行中 ──")));
        for i in 0..app.run_count {
            let idx = items.len();
            items.push(ListItem::new(job_row(app, &app.rows[i], true, width)));
            flat_of_row.push(idx);
        }
    }
    if app.job_count > app.run_count {
        items.push(ListItem::new(dim("── 最近任务 ──")));
        for i in app.run_count..app.job_count {
            let idx = items.len();
            items.push(ListItem::new(job_row(app, &app.rows[i], false, width)));
            flat_of_row.push(idx);
        }
    }
    if app.rows.len() > app.job_count {
        items.push(ListItem::new(dim("── 批次 ──")));
        for i in app.job_count..app.rows.len() {
            let idx = items.len();
            items.push(ListItem::new(batch_row(&app.rows[i], width)));
            flat_of_row.push(idx);
        }
    }
    if items.is_empty() {
        items.push(ListItem::new(Span::raw(
            "（暂无任务。按 n 新建，或运行 dsho 启动任务。）",
        )));
    }
    (items, flat_of_row)
}

fn job_row(app: &App, row: &crate::app::Row, is_run: bool, width: usize) -> Line<'static> {
    let j = row.job.as_ref().unwrap();
    let icon = if j.status == "running" {
        spin_icon(app)
    } else {
        status_icon(&j.status)
    };
    let color = status_color(&j.status);
    let name = if j.name.trim().is_empty() {
        j.title.clone()
    } else {
        j.name.clone()
    };

    let mut parts: Vec<String> = Vec::new();
    if j.progress.steps > 0 || j.progress.tool_calls > 0 {
        parts.push(format!(
            "{}步/{}工具",
            j.progress.steps, j.progress.tool_calls
        ));
    }
    if is_run
        && let Some(t) = &j.progress.last_tool
        && !t.is_empty()
    {
        parts.push(t.clone());
    }
    if let Some(d) = crate::app::job_dur(j) {
        parts.push(d);
    }
    let suffix = if parts.is_empty() {
        String::new()
    } else {
        format!("  {}", parts.join("  "))
    };
    let right_plain = format!("{}{}", j.status, suffix);

    let avail = width
        .saturating_sub(width_of(&right_plain))
        .saturating_sub(4);
    let name_t = truncate_width(&name, avail.max(4));
    let left = format!("  {icon} {name_t}");
    let pad = width
        .saturating_sub(width_of(&left) + width_of(&right_plain))
        .max(1);

    Line::from(vec![
        Span::raw("  "),
        col(color, icon),
        Span::raw(format!(" {name_t}")),
        Span::raw(" ".repeat(pad)),
        col(color, &j.status),
        Span::raw(suffix),
    ])
}

fn batch_row(row: &crate::app::Row, width: usize) -> Line<'static> {
    let b = row.batch.as_ref().unwrap();
    let icon = status_icon(&b.status);
    let color = status_color(&b.status);
    let base = std::path::Path::new(&b.root)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let counts = batch_counts(b);
    let label = format!("批次 {base}");
    let right_plain = format!("{}  {}", b.status, counts);

    let avail = width
        .saturating_sub(width_of(&right_plain))
        .saturating_sub(4);
    let label = truncate_width(&label, avail.max(6));
    let left = format!("  {icon} {label}");
    let pad = width
        .saturating_sub(width_of(&left) + width_of(&right_plain))
        .max(1);

    Line::from(vec![
        Span::raw("  "),
        col(color, icon),
        Span::raw(format!(" {label}")),
        Span::raw(" ".repeat(pad)),
        col(color, &b.status),
        Span::raw(format!("  {counts}")),
    ])
}

fn batch_total(b: &crate::dsho::Batch) -> i64 {
    if b.total > 0 {
        b.total
    } else {
        b.counts.values().sum()
    }
}

fn batch_counts(b: &crate::dsho::Batch) -> String {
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

fn render_list(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(2),
    ])
    .split(area);

    let base = format!(
        " dsh TUI  web-ui:{}  任务:{}  批次:{}  自动刷新:{}",
        app.web_ui,
        app.job_count,
        app.rows.len().saturating_sub(app.job_count),
        if app.auto { "开" } else { "关" }
    );
    let mut spans: Vec<Span<'static>> = vec![Span::raw(base)];
    if !app.err.is_empty() {
        spans.push(Span::raw("  "));
        spans.push(styled(
            &format!("⚠ {}", truncate(&app.err, 30)),
            Style::default().fg(Color::Red),
        ));
    } else if !app.msg.is_empty() {
        spans.push(Span::raw("  "));
        spans.push(dim(&format!("· {}", truncate(&app.msg, 30))));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), chunks[0]);
    f.render_widget(Paragraph::new(sep_line()), chunks[1]);

    let (items, flat_of_row) = build_list_items(app, chunks[2].width as usize);
    let selected_flat = flat_of_row.get(app.selected).copied().unwrap_or(0);
    let height = chunks[2].height as usize;
    if height > 0 {
        if selected_flat < app.list_offset {
            app.list_offset = selected_flat;
        } else if selected_flat >= app.list_offset + height {
            app.list_offset = selected_flat - height + 1;
        }
        let max_off = items.len().saturating_sub(height);
        if app.list_offset > max_off {
            app.list_offset = max_off;
        }
    }
    let mut state = ListState::default();
    state.select(Some(selected_flat));
    *state.offset_mut() = app.list_offset;
    let list = List::new(items).highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    f.render_stateful_widget(list, chunks[2], &mut state);

    f.render_widget(Paragraph::new(sep_line()), chunks[3]);
    let footer = vec![
        Line::from(Span::raw(
            " ↑/↓ 选择  Enter 详情  l 日志  r 结果  f 文件  c 取消  n 新任务  o 聊天",
        )),
        Line::from(Span::raw(format!(
            " Ctrl+O 会话  Ctrl+P 命令  R 刷新  t 自动[{}]  g/G 首尾  q 退出",
            if app.auto { "开" } else { "关" }
        ))),
    ];
    if app.leader.is_some() {
        f.render_widget(
            Line::from(col(
                Color::Cyan,
                " Ctrl+X  L 会话列表   N 新建会话   Esc 取消",
            )),
            chunks[4],
        );
    } else {
        f.render_widget(Paragraph::new(footer), chunks[4]);
    }
}

// ---------- 滚动视图 ----------

fn render_scroll(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let title = match app.scroll_kind {
        ScrollKind::Detail => "任务详情",
        ScrollKind::Logs => "日志",
        ScrollKind::Result => "结果",
    };
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .split(area);

    let head = format!(" {title}  {}", app.content_ref);
    f.render_widget(
        Paragraph::new(Line::from(Span::raw(truncate_width(
            &head,
            area.width as usize,
        )))),
        chunks[0],
    );
    f.render_widget(Paragraph::new(sep_line()), chunks[1]);

    let paragraph = Paragraph::new(app.content.as_str()).wrap(Wrap { trim: false });
    let line_count = paragraph.line_count(chunks[2].width);
    let max_scroll = line_count.saturating_sub(chunks[2].height as usize);
    if app.content_scroll as usize > max_scroll {
        app.content_scroll = max_scroll as u16;
    }
    let p = paragraph.scroll((app.content_scroll, 0));
    f.render_widget(p, chunks[2]);

    let pos = format!("[{}/{}]", app.content_scroll as usize + 1, max_scroll + 1);
    let footer = if app.scroll_kind == ScrollKind::Result && app.msg_at.is_some() {
        app.msg.clone()
    } else {
        let hint = if app.scroll_kind == ScrollKind::Result {
            " m 预览 Markdown "
        } else {
            ""
        };
        format!("{hint} ↑/↓ 滚动  PgUp/PgDn 翻页  g/G 首尾  Esc 返回  {pos}")
    };
    f.render_widget(Paragraph::new(Line::from(Span::raw(footer))), chunks[3]);
}

// ---------- 聊天 ----------

fn render_editor(f: &mut Frame, area: Rect, editor: &crate::editor::Editor) {
    let [prefix, input] =
        Layout::horizontal([Constraint::Length(3), Constraint::Min(0)]).areas(area);
    f.render_widget(Line::from(col(Color::Cyan, " ❯")), prefix);
    editor.render(f, input);
}

fn details_lines<'a>(
    out: &mut Vec<Line<'a>>,
    tools: &'a [String],
    thinking: &'a str,
    show: bool,
    show_thinking: bool,
) {
    let hidden = tools.iter().filter(|t| !t.starts_with("错误:")).count();
    if !show && hidden > 0 {
        out.push(Line::from(dim(&format!(
            "  ▸ {hidden} 条工具记录  /details 展开"
        ))));
    }
    if !thinking.is_empty() && !show_thinking {
        out.push(Line::from(dim("  ▸ 思考  Ctrl+T 展开")));
    }
    if show_thinking && !thinking.is_empty() {
        out.push(Line::from(dim("  ▾ 思考  Ctrl+T 收起")));
        out.extend(
            thinking
                .lines()
                .map(|l| Line::from(l).style(Style::default().add_modifier(DIM))),
        );
    }
    for tool in tools {
        if tool.starts_with("错误:") {
            out.push(Line::from(tool.as_str()).style(Style::default().fg(Color::Red)));
        } else if show {
            out.push(Line::from(tool.as_str()).style(Style::default().add_modifier(DIM)));
        }
    }
}

fn warning_lines<'a>(lines: &mut Vec<Line<'a>>, warnings: &'a [String]) {
    for warning in warnings {
        lines.push(
            Line::from(vec![Span::raw("⚠ "), Span::raw(warning.as_str())])
                .style(Style::default().fg(Color::Yellow)),
        );
    }
}

fn build_chat_lines(app: &App) -> Vec<Line<'_>> {
    let mut lines = Vec::new();
    if app.chat.msgs.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(col(Color::Cyan, "  开始新会话")));
        lines.push(Line::from(dim("  输入问题，或按 Ctrl+O 继续之前的对话")));
        lines.push(Line::from(dim(
            "  输入 / 查看命令，/mmm 预览 Markdown，Ctrl+J 换行",
        )));
    }
    for (index, msg) in app.chat.msgs.iter().enumerate() {
        match msg.role {
            Role::User => {
                for (i, text) in msg.text.lines().enumerate() {
                    lines.push(Line::from(vec![
                        col(Color::Cyan, if i == 0 { "❯ " } else { "  " }),
                        Span::raw(text),
                    ]));
                }
            }
            Role::System => lines.extend(msg.text.lines().map(|s| Line::from(dim(s)))),
            Role::Assistant => {
                warning_lines(&mut lines, &msg.warnings);
                details_lines(
                    &mut lines,
                    &msg.tools,
                    &msg.thinking,
                    app.details,
                    app.show_thinking,
                );
                lines.extend(app.chat.formatted.lines(index, &msg.text));
            }
        }
        lines.push(Line::from(""));
    }
    if app.chat.busy {
        warning_lines(&mut lines, &app.chat.warnings);
        details_lines(
            &mut lines,
            &app.chat.tool_lines,
            &app.chat.thinking,
            app.details,
            app.show_thinking,
        );
        lines.extend(
            app.chat
                .formatted
                .lines(app.chat.msgs.len(), &app.chat.streaming),
        );
        lines.push(Line::from(col(Color::Green, "▌")));
    }
    lines
}

// 在终端列边界折行。中文可以逐字换行，较短的 ASCII 字段尽量留在同一行。
fn chat_rows(lines: Vec<Line<'_>>, width: usize) -> Vec<Line<'_>> {
    let width = width.max(1);
    let mut rows = Vec::new();
    for line in lines {
        if line.width() <= width {
            rows.push(line);
            continue;
        }
        let plain = line.to_string();
        let body = plain.trim_start();
        let indent = if body.starts_with("• ") || body.starts_with("❯ ") {
            (plain.len() - body.len() + 2).min(width.saturating_sub(4))
        } else {
            0
        };
        let mut row = Line::default().style(line.style);
        let mut used = 0;
        for span in &line.spans {
            let mut buf = String::new();
            let mut ascii = false;
            for (i, g) in span.content.grapheme_indices(true) {
                let size = g.width();
                let token = g.is_ascii() && !g.trim().is_empty();
                let word = if token && !ascii {
                    span.content[i..]
                        .bytes()
                        .take_while(u8::is_ascii_graphic)
                        .count()
                } else {
                    0
                };
                ascii = token;
                if used > 0
                    && (used + size > width || (word <= width - indent && used + word > width))
                {
                    if !buf.is_empty() {
                        row.push_span(Span::styled(std::mem::take(&mut buf), span.style));
                    }
                    rows.push(row);
                    row = Line::default().style(line.style);
                    if indent > 0 {
                        row.push_span(" ".repeat(indent));
                    }
                    used = indent;
                }
                buf.push_str(g);
                used += size;
            }
            if !buf.is_empty() {
                row.push_span(Span::styled(buf, span.style));
            }
        }
        rows.push(row);
    }
    rows
}

fn render_chat(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let actions = if app.chat.busy {
        vec![]
    } else {
        app.palette.matches(app.chat.input.text())
    };
    let popup = app.palette.query.is_some();
    let menu_h = (actions.len().max(usize::from(popup)) as u16).min(area.height.saturating_sub(7));
    let input_h = if popup {
        1
    } else {
        app.chat.input.height(area.width.saturating_sub(3))
    };
    let [header, rule, messages, menu, divider, input, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(menu_h),
        Constraint::Length(1),
        Constraint::Length(input_h),
        Constraint::Length(1),
    ])
    .areas(area);

    let cwd = app
        .chat
        .cwd
        .clone()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();
    let id = app.chat.session_id.as_deref().unwrap_or("新会话");
    let name = if area.width >= 100 {
        id.to_owned()
    } else {
        short_id(id)
    };
    let state = if app.chat.busy {
        if let Some((_, name)) = app.chat.running_tools.last() {
            format!(" {} 正在运行 {} ", spin_icon(app), truncate(name, 24))
        } else {
            format!(" {} 输出中 ", spin_icon(app))
        }
    } else {
        String::new()
    };
    let usage = &app.chat.context;
    let (meter, color) = match (usage.used, usage.limit) {
        (Some(n), Some(limit)) => {
            let pct = n as f64 * 100.0 / limit as f64;
            let color = if pct >= 90.0 {
                Color::Red
            } else if pct >= 75.0 {
                Color::Yellow
            } else {
                Color::Cyan
            };
            let meter = if area.width < 80 {
                format!("上下文 {pct:.1}% ")
            } else {
                format!("上下文 {pct:.1}% ({n}/{limit}) ")
            };
            (meter, color)
        }
        (Some(n), None) => (format!("上下文 {n} tokens "), Color::Cyan),
        _ => ("上下文 -- ".to_owned(), Color::DarkGray),
    };
    let path_width = (area.width as usize)
        .saturating_sub(12 + width_of(&name) + width_of(&state) + width_of(&meter));
    f.render_widget(
        Line::from(vec![
            col(Color::Cyan, " dsh  "),
            col(color, &meter),
            col(Color::Green, &state),
            Span::raw(name),
            dim("  ·  "),
            dim(&path_tail(&cwd.to_string_lossy(), path_width)),
        ]),
        header,
    );
    f.render_widget(sep_line(), rule);

    let rows = chat_rows(build_chat_lines(app), messages.width as usize);
    let bottom = rows
        .len()
        .saturating_sub(messages.height as usize)
        .min(u16::MAX as usize) as u16;
    let scroll = if app.chat.follow {
        bottom
    } else {
        app.chat.scroll.min(bottom)
    };
    f.render_widget(Paragraph::new(rows).scroll((scroll, 0)), messages);
    app.chat.scroll = scroll;
    app.chat.follow = scroll == bottom;

    if !actions.is_empty() {
        let items = actions.iter().map(|a| {
            ListItem::new(Line::from(vec![
                col(Color::Cyan, &format!(" {:<11}", a.name)),
                Span::raw(a.label),
                dim(&format!("  {}", a.shortcut)),
            ]))
        });
        let mut state = ListState::default().with_selected(Some(app.palette.selected));
        f.render_stateful_widget(
            List::new(items).highlight_style(Style::default().add_modifier(Modifier::REVERSED)),
            menu,
            &mut state,
        );
    } else if popup {
        f.render_widget(Line::from(dim(" 没有匹配的命令")), menu);
    }
    if let Some(next) = app.chat.queue.front() {
        let status = if app.chat.busy { "排队" } else { "暂停" };
        f.render_widget(
            Line::from(vec![
                col(
                    Color::Yellow,
                    &format!(" {status} {} · /queue · 下一条 ", app.chat.queue.len()),
                ),
                Span::raw(next.lines().next().unwrap_or_default()),
            ]),
            divider,
        );
    } else {
        f.render_widget(sep_line(), divider);
    }
    if let Some(query) = &app.palette.query {
        search_bar(f, input, " 命令 ❯ ", query);
    } else {
        render_editor(f, input, &app.chat.input);
    }
    let hint = if app.leader.is_some() {
        " Ctrl+X  L 会话列表   N 新建会话   Esc 取消"
    } else if app.chat.busy {
        " Enter 加入队列   /queue 管理   Ctrl+C 中断并暂停"
    } else if menu_h > 0 {
        " ↑↓ 选择   Enter 执行   Tab 补全   Esc 关闭"
    } else if !app.chat.queue.is_empty() {
        " Enter 加入队列   /queue run 继续   /queue clear 清空"
    } else if !app.chat.follow {
        " ↑ 正在浏览历史   Ctrl+End 跟随输出   PgUp/PgDn 翻页"
    } else {
        " Enter 发送   Ctrl+J 换行   Ctrl+P 命令   Ctrl+O 会话   Esc 任务列表"
    };
    f.render_widget(
        Line::from(vec![col(Color::Cyan, " F2 复制 "), dim(hint)]),
        footer,
    );
}

fn path_tail(s: &str, width: usize) -> String {
    if width_of(s) <= width {
        return s.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut start = s.len();
    let mut used = 1;
    for (i, c) in s.grapheme_indices(true).rev() {
        used += c.width();
        if used > width {
            break;
        }
        start = i;
    }
    format!("…{}", &s[start..])
}

fn search_bar(f: &mut Frame, area: Rect, label: &str, query: &str) {
    if area.is_empty() {
        return;
    }
    let visible = path_tail(
        query,
        (area.width as usize).saturating_sub(width_of(label) + 1),
    );
    let col_no = (width_of(label) + width_of(&visible)).min(area.width as usize - 1);
    f.render_widget(
        Line::from(vec![col(Color::Cyan, label), Span::raw(visible)]),
        area,
    );
    f.set_cursor_position((area.x + col_no as u16, area.y));
}

// ---------- 会话恢复 ----------

fn render_resume(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let [title, search, rule, body, info, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    let p = &mut app.picker;
    let scope = if p.local {
        "当前目录"
    } else {
        "全部目录"
    };
    f.render_widget(
        Line::from(vec![
            col(Color::Cyan, " 会话  "),
            Span::raw(format!("{scope}  {} / {}", p.visible.len(), p.items.len())),
            dim("   Ctrl+A 切换范围"),
        ]),
        title,
    );
    search_bar(f, search, " 搜索 ❯ ", &p.query);
    f.render_widget(sep_line(), rule);
    if p.visible.is_empty() {
        let text = if p.loading() {
            " 正在读取会话…"
        } else if p.items.is_empty() {
            " 没有历史会话"
        } else {
            " 没有匹配项，试试其他关键词或按 Ctrl+A 切换范围"
        };
        f.render_widget(Line::from(dim(text)), body);
    } else {
        let height = body.height as usize;
        let width = body.width as usize;
        p.offset = p
            .offset
            .min(p.selected)
            .max((p.selected + 1).saturating_sub(height))
            .min(p.visible.len().saturating_sub(height));
        for (row, &i) in p.visible[p.offset..].iter().take(height).enumerate() {
            let s = &p.items[i];
            let selected = p.offset + row == p.selected;
            let name = if s.title.is_empty() {
                "（无标题）"
            } else {
                &s.title
            };
            let time = s.updated_at().as_ref().map(rel_time).unwrap_or_default();
            let meta = if width >= 50 {
                format!("  {}  {time}", short_id(&s.id))
            } else {
                String::new()
            };
            let dir = if width >= 80 {
                path_tail(&s.cwd, width / 4)
            } else {
                String::new()
            };
            let room = width.saturating_sub(width_of(&dir) + width_of(&meta) + 4);
            let text = truncate_width(name, room);
            let pad = " ".repeat(room.saturating_sub(width_of(&text)) + 2);
            let line = Line::from(vec![
                col(Color::Cyan, if selected { "› " } else { "  " }),
                Span::raw(text),
                Span::raw(pad),
                dim(&dir),
                col(Color::Cyan, &meta),
            ]);
            let rect = Rect::new(body.x, body.y + row as u16, body.width, 1);
            f.render_widget(
                if selected {
                    line.style(Style::default().add_modifier(Modifier::REVERSED))
                } else {
                    line
                },
                rect,
            );
        }
    }
    if !p.error.is_empty() {
        f.render_widget(Line::from(col(Color::Red, &p.error)), info);
    } else if let Some(s) = p.current() {
        f.render_widget(Line::from(dim(&format!(" {}  {}", s.cwd, s.id))), info);
    }
    f.render_widget(
        Line::from(dim(" 标题 / 目录 / ID   ↑↓ 选择   Enter 恢复   Esc 返回")),
        footer,
    );
}

// ---------- 确认 / 输入 ----------

fn render_confirm(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let chunks = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .split(area);
    f.render_widget(
        Paragraph::new(Line::from(Span::raw(format!(" {}", app.confirm_msg)))),
        chunks[0],
    );
    f.render_widget(Paragraph::new(sep_line()), chunks[1]);
    f.render_widget(
        Paragraph::new(Line::from(Span::raw(" 按 y/Enter 确认取消，n/Esc 返回"))),
        chunks[2],
    );
}

fn render_input(f: &mut Frame, app: &mut App) {
    let area = f.area();
    let [title, rule, input, footer, _] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(app.input.height(area.width.saturating_sub(3))),
        Constraint::Length(1),
        Constraint::Min(0),
    ])
    .areas(area);
    f.render_widget(
        Line::from(col(Color::Cyan, " 新任务 · 提交后进入聊天")),
        title,
    );
    f.render_widget(sep_line(), rule);
    render_editor(f, input, &app.input);
    f.render_widget(
        Line::from(dim(" Enter 提交   Ctrl+J 换行   Esc 取消")),
        footer,
    );
}

fn render_markdown(f: &mut Frame, preview: &mut crate::markdown::Markdown) {
    let area = f.area();
    if let Some(doc) = &mut preview.doc {
        let [head, rule, body, warning, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(u16::from(!doc.error.is_empty())),
            Constraint::Length(1),
        ])
        .areas(area);
        let raw = doc.raw || doc.rendered.is_none();
        let mode = if doc.raw {
            "源码"
        } else if doc.loading() {
            "mmm 渲染中…"
        } else if raw {
            "源码"
        } else {
            "mmm"
        };
        let prefix = format!(" {mode}  ");
        let name = path_tail(
            &doc.title,
            (head.width as usize).saturating_sub(width_of(&prefix)),
        );
        f.render_widget(
            Line::from(vec![col(Color::Cyan, &prefix), Span::raw(name)]),
            head,
        );
        f.render_widget(sep_line(), rule);
        doc.page = body.height.max(1);
        let max = if raw {
            let text = if doc.source.is_empty() {
                "（空文档）"
            } else {
                doc.source.as_str()
            };
            let paragraph = Paragraph::new(text).wrap(Wrap { trim: false });
            markdown_page(f, body, paragraph, &mut doc.scroll).1
        } else {
            let (paragraph, max) =
                markdown_page(f, body, doc.rendered.take().unwrap(), &mut doc.scroll);
            doc.rendered = Some(paragraph);
            max
        };
        if !doc.error.is_empty() {
            f.render_widget(Line::from(col(Color::Yellow, &doc.error)), warning);
        }
        let footer_text = format!(
            " {}/{}  v 预览/源码  r 重载  ↑↓ 滚动  PgUp/PgDn 翻页  Esc 返回",
            doc.scroll as usize + 1,
            max as usize + 1
        );
        f.render_widget(Line::from(dim(&footer_text)), footer);
    } else if let Some(b) = &preview.browser {
        let [title, search, rule, body, hint] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let visible = b.matches();
        let prefix = format!(" Markdown · {}  ", visible.len());
        f.render_widget(
            Line::from(vec![
                col(Color::Cyan, &prefix),
                dim(&path_tail(
                    &b.title,
                    (area.width as usize).saturating_sub(width_of(&prefix)),
                )),
            ]),
            title,
        );
        search_bar(f, search, " 搜索 ❯ ", &b.query);
        f.render_widget(sep_line(), rule);
        if visible.is_empty() {
            f.render_widget(Line::from(dim(" 没有匹配的文件")), body);
        } else {
            let items = visible.iter().map(|entry| {
                ListItem::new(path_tail(
                    &entry.label,
                    (body.width as usize).saturating_sub(2),
                ))
            });
            let list = List::new(items)
                .highlight_symbol("› ")
                .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
            let mut state = ListState::default().with_selected(Some(b.selected));
            f.render_stateful_widget(list, body, &mut state);
        }
        let line = if b.error.is_empty() {
            dim(" ↑↓ 选择  Enter 进入目录或预览 .md  Esc 返回")
        } else {
            col(Color::Yellow, &b.error)
        };
        f.render_widget(Line::from(line), hint);
    }
}

fn markdown_page<'a>(
    f: &mut Frame,
    area: Rect,
    paragraph: Paragraph<'a>,
    scroll: &mut u16,
) -> (Paragraph<'a>, u16) {
    let max = paragraph
        .line_count(area.width)
        .saturating_sub(area.height as usize)
        .min(u16::MAX as usize) as u16;
    *scroll = (*scroll).min(max);
    let paragraph = paragraph.scroll((*scroll, 0));
    f.render_widget(&paragraph, area);
    (paragraph, max)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::ChatEvent;
    use crate::session::ChatMsg;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend};

    fn key(app: &mut App, code: KeyCode) {
        assert!(!app.on_key(KeyEvent::new(code, KeyModifiers::NONE)));
    }

    #[test]
    #[ignore = "需要 PATH 中的 mmm"]
    fn mmm_chat_stream() {
        let mut app = App::new(std::sync::mpsc::channel().0);
        app.chat.busy = true;
        let wait = |app: &mut App| {
            let chat = &mut app.chat;
            let start = std::time::Instant::now();
            while !chat.formatted.poll(&chat.msgs, &chat.streaming) {
                assert!(start.elapsed().as_secs() < 22);
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
        };
        let display = |app: &App| {
            build_chat_lines(app)
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        };
        app.on_chat_event(ChatEvent::Text("# Hello\n".into()));
        wait(&mut app);
        assert!(display(&app).contains("Hello"));
        assert!(!display(&app).contains("# Hello"));
        app.on_chat_event(ChatEvent::Text("* **标题".into()));
        assert!(display(&app).contains("Hello\n• 标题"));
        app.on_chat_event(ChatEvent::Text("**：测试\n* **world**".into()));
        assert!(!display(&app).contains('*'));
        app.on_chat_event(ChatEvent::Done);
        wait(&mut app);
        assert!(display(&app).contains("world"));
        assert!(!display(&app).contains('*'), "{}", display(&app));
        assert!(display(&app).contains("• 标题：测试"));
        assert!(
            app.chat
                .formatted
                .lines(0, &app.chat.msgs[0].text)
                .iter()
                .flat_map(|l| &l.spans)
                .any(|s| s.content == "标题" && s.style.add_modifier.contains(Modifier::BOLD))
        );
    }

    #[test]
    #[ignore = "需要 PATH 中的 mmm"]
    fn chinese_report_layout() {
        let mut chat = crate::markdown::ChatMarkdown::default();
        let report = "- **状态**：数据库中 `tasks.status` 仍为 `created`，当前活动持续写入，提取隐藏 API、参数、子域和对象存储。\n- **已新增资产**：\n  - endpoint 82\n\n  - subdomain 52\n\n  - ip 10";
        for done in [false, true] {
            if done {
                let start = std::time::Instant::now();
                while !chat.poll(&[], report) {
                    assert!(start.elapsed().as_secs() < 22);
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
            }
            for width in [32, 53, 80, 120] {
                let rows = chat_rows(chat.lines(0, report), width);
                let mut terminal = Terminal::new(TestBackend::new(width as u16, 24)).unwrap();
                let n = rows.len();
                assert!(rows.iter().all(|r| r.width() <= width));
                terminal
                    .draw(|f| f.render_widget(Paragraph::new(rows), f.area()))
                    .unwrap();
                let buf = terminal.backend().buffer();
                let visible: Vec<String> = (0..n)
                    .map(|y| {
                        let mut line = String::new();
                        let mut x = 0;
                        while x < width {
                            let symbol = buf[(x as u16, y as u16)].symbol();
                            line.push_str(symbol);
                            x += symbol.width().max(1);
                        }
                        line.trim_end().to_owned()
                    })
                    .collect();
                assert!(visible[0].starts_with("• 状态"));
                assert!(visible.last().unwrap().starts_with("  • ip"));
                assert!(visible.iter().all(|l| !l.is_empty()));
                assert!(visible.iter().any(|l| l.contains("tasks.status")));
                let joined = visible.join("").replace(' ', "");
                assert_eq!(
                    joined,
                    "•状态：数据库中tasks.status仍为created，当前活动持续写入，提取隐藏API、参数、子域和对象存储。•已新增资产：•endpoint82•subdomain52•ip10"
                );
            }
        }
    }

    #[test]
    fn scrolling_stays_put_at_turn_end_and_resumes_at_bottom() {
        let mut app = App::new(std::sync::mpsc::channel().0);
        app.view = View::Chat;
        app.chat.busy = true;
        app.chat.streaming = "line\n".repeat(40);
        let mut terminal = Terminal::new(TestBackend::new(40, 12)).unwrap();
        let mut draw = |app: &mut App| {
            terminal.draw(|f| render(f, app)).unwrap();
        };
        draw(&mut app);
        let bottom = app.chat.scroll;
        key(&mut app, KeyCode::PageUp);
        draw(&mut app);
        assert_eq!(app.chat.scroll, bottom - 10);
        app.on_chat_event(ChatEvent::Done);
        draw(&mut app);
        assert!(!app.chat.follow);
        assert_eq!(app.chat.scroll, bottom - 10);
        key(&mut app, KeyCode::PageDown);
        draw(&mut app);
        assert!(app.chat.follow);
    }

    #[test]
    fn narrow_views_and_search_do_not_overflow() {
        let mut app = App::new(std::sync::mpsc::channel().0);
        app.chat.input.set("/".into());
        app.picker.query = "测试".repeat(30);
        for (w, h) in [(1, 1), (22, 6), (48, 12)] {
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            for view in [View::List, View::Chat, View::Resume, View::Input] {
                app.view = view;
                t.draw(|f| render(f, &mut app)).unwrap();
            }
        }
    }

    #[test]
    fn history_skips_assistant_and_restores_draft() {
        let mut app = App::new(std::sync::mpsc::channel().0);
        app.view = View::Chat;
        for (role, text) in [
            (Role::User, "first"),
            (Role::Assistant, "reply"),
            (Role::User, "last"),
        ] {
            app.chat.msgs.push(ChatMsg {
                role,
                text: text.into(),
                ..Default::default()
            });
        }
        app.on_paste("草稿");
        for (code, text) in [
            (KeyCode::Up, "last"),
            (KeyCode::Up, "first"),
            (KeyCode::Down, "last"),
            (KeyCode::Down, "草稿"),
        ] {
            key(&mut app, code);
            assert_eq!(app.chat.input.text(), text);
        }
    }

    #[test]
    fn ctrl_t_toggles_thinking_without_touching_tools_or_draft() {
        let mut app = App::new(std::sync::mpsc::channel().0);
        app.chat.busy = true;
        app.chat.input.set("草稿".into());
        app.chat.tool_lines.push("调用记录".into());
        app.on_chat_event(ChatEvent::Thinking("思考内容".into()));
        let toggle = KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL);
        let visible = |app: &App, s: &str| {
            build_chat_lines(app)
                .iter()
                .any(|l| l.to_string().contains(s))
        };
        assert!(!visible(&app, "思考内容"));
        app.on_key(toggle);
        assert!(visible(&app, "思考内容"));
        assert!(!visible(&app, "调用记录"));
        app.on_chat_event(ChatEvent::Done);
        assert!(visible(&app, "思考内容"));
        app.details = true;
        app.on_key(toggle);
        assert!(!visible(&app, "思考内容"));
        assert!(visible(&app, "调用记录"));
        assert_eq!(app.chat.input.text(), "草稿");
    }

    #[test]
    fn collapsed_tools_keep_errors_visible() {
        let mut lines = Vec::new();
        let tools = ["tool record".into(), "错误: 402".into()];
        details_lines(&mut lines, &tools, "", false, false);
        assert_eq!(lines.last().unwrap().to_string(), "错误: 402");
        assert!(lines.iter().all(|l| !l.to_string().contains("tool record")));
    }
}
