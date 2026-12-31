mod app;
mod dsho;
mod editor;
mod markdown;
mod navigation;
mod session;
mod ui;

use app::{App, ChatEvent, View};
use crossterm::event::{self, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::backend::CrosstermBackend;
use ratatui::{Terminal, style::Stylize};
use std::io::{self, IsTerminal};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn main() -> io::Result<()> {
    if !io::stdin().is_terminal() {
        eprintln!("dshtui: 需要在终端中运行");
        std::process::exit(1);
    }
    let (chat_tx, chat_rx) = mpsc::channel::<ChatEvent>();
    let mut app = App::new(chat_tx);

    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() == Some(std::ffi::OsStr::new("--project-chat")) {
        let path = args
            .next()
            .ok_or_else(|| io::Error::other("缺少会话记录路径"))?;
        app.project_chat(path.into()).map_err(io::Error::other)?;
    }
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        event::EnableMouseCapture,
        event::EnableBracketedPaste
    )?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut tick = Instant::now();
    let res = run_loop(&mut terminal, &mut app, chat_rx, &mut tick);

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        event::DisableBracketedPaste,
        event::DisableMouseCapture,
        LeaveAlternateScreen
    )?;
    terminal.show_cursor()?;
    res
}

// 让终端原生选区负责复制，避免中文宽字符、滚动偏移和远程剪贴板映射问题。
fn select_text(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> io::Result<()> {
    use event::{KeyCode, KeyModifiers};
    execute!(terminal.backend_mut(), event::DisableMouseCapture)?;
    terminal.draw(|f| {
        ui::render(f, app);
        let area = f.area();
        let footer =
            ratatui::layout::Rect::new(area.x, area.bottom().saturating_sub(1), area.width, 1);
        f.render_widget(ratatui::widgets::Clear, footer);
        f.render_widget(
            ratatui::text::Line::from(
                " 复制模式  拖选文字 → Ctrl+Shift+C 或终端复制   Esc/F2 返回",
            )
            .reversed(),
            footer,
        );
    })?;
    // 只暂停重绘。后台继续生成，返回后主循环处理排队的消息。
    loop {
        match event::read()? {
            Event::Key(k)
                if k.kind == KeyEventKind::Press
                    && (matches!(k.code, KeyCode::Esc | KeyCode::F(2))
                        || (k.code == KeyCode::Char('c')
                            && k.modifiers == KeyModifiers::CONTROL)) =>
            {
                break;
            }
            Event::Resize(..) => break,
            _ => {}
        }
    }
    execute!(terminal.backend_mut(), event::EnableMouseCapture)
}

fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    chat_rx: mpsc::Receiver<ChatEvent>,
    tick: &mut Instant,
) -> io::Result<()> {
    terminal.draw(|f| ui::render(f, app))?;
    loop {
        let mut dirty = false;
        if event::poll(Duration::from_millis(50))? {
            dirty = true;
            match event::read()? {
                Event::Key(k)
                    if k.kind == KeyEventKind::Press
                        && k.code == event::KeyCode::F(2)
                        && app.view == View::Chat
                        && app.markdown.is_none() =>
                {
                    select_text(terminal, app)?
                }
                Event::Key(k) => {
                    if k.kind != KeyEventKind::Release && app.on_key(k) {
                        break;
                    }
                }
                Event::Mouse(m) => app.on_mouse(m),
                Event::Paste(text) => app.on_paste(&text),
                _ => {}
            }
        }
        while let Ok(ev) = chat_rx.try_recv() {
            app.on_chat_event(ev);
            dirty = true;
        }
        if app.view == View::Chat && app.markdown.is_none() {
            let chat = &mut app.chat;
            dirty |= chat.formatted.poll(&chat.msgs, &chat.streaming);
        }
        if let Some(preview) = &mut app.markdown {
            dirty |= preview.poll();
        }
        if app.auto
            && app.markdown.is_none()
            && app.view == View::List
            && app
                .last_refresh
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        {
            app.refresh();
            dirty = true;
        }
        if tick.elapsed() >= Duration::from_millis(160) {
            *tick = Instant::now();
            app.spinner += 1;
            dirty |= app.markdown.is_none()
                && ((app.view == View::List && app.run_count > 0) || app.chat.busy);
        }
        if app
            .leader
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(2))
        {
            app.leader = None;
            dirty = true;
        }
        let before = app.msg_at;
        app.prune_msg();
        dirty |= before != app.msg_at;
        if app.view == View::Resume {
            dirty |= app.picker.poll();
        }
        if dirty {
            terminal.draw(|f| ui::render(f, app))?;
        }
    }
    Ok(())
}
