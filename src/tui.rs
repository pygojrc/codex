//! A standalone terminal surface for the same room operations as the MCP server.
use crate::client::{Client, Room};
use anyhow::{Context, Result, ensure};
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind, KeyModifiers,
};
use ratatui::{
    prelude::*,
    widgets::{Block, Paragraph, Wrap},
};
use serde_json::{Value as V, json};
use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

fn clean(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect()
}
#[derive(Default)]
struct View {
    room: Option<Arc<Room>>,
    messages: Vec<V>,
    before: Option<String>,
    input: String,
    files: Vec<String>,
    reply: Option<String>,
    status: String,
    connection_error: Option<String>,
    directory: Option<Vec<String>>,
    scroll: usize,
    help: bool,
}
enum ResultView {
    Load(Arc<Room>, V),
    History(V, bool),
    Sent(V),
    Notice(String),
    Directory(Vec<String>),
}
impl View {
    fn apply(&mut self, v: ResultView) {
        match v {
            ResultView::Load(room, page) => {
                self.connection_error = None;
                self.directory = None;
                self.room = Some(room);
                self.messages.clear();
                self.files.clear();
                self.reply = None;
                self.scroll = 0;
                self.status = "已连接".into();
                self.merge(page, true)
            }
            ResultView::History(page, older) => self.merge(page, older),
            ResultView::Sent(m) => {
                if !self.messages.iter().any(|x| x["id"] == m["id"]) {
                    self.messages.push(m);
                }
                self.files.clear();
                self.reply = None;
                self.scroll = 0;
                self.status = "已发送".into();
            }
            ResultView::Notice(msg) => self.status = msg,
            ResultView::Directory(rows) => {
                self.directory = Some(rows);
                self.scroll = 0;
                self.status = "用 /use ID 选择，Esc 关闭列表".into();
            }
        }
    }
    fn merge(&mut self, mut p: V, older: bool) {
        let mut new_items = p["items"].take();
        let Some(items) = new_items.as_array_mut() else {
            return;
        };
        let ids: HashSet<_> = items.iter().map(|x| x["id"].clone()).collect();
        self.messages.retain(|m| !ids.contains(&m["id"]));
        if older || self.before.is_none() {
            self.before = p["prev_cursor"].as_str().map(str::to_owned);
        }
        if older {
            items.append(&mut self.messages);
            self.messages = std::mem::take(items);
        } else {
            self.messages.append(items);
        }
    }
    fn draw(&mut self, f: &mut Frame) {
        let [head, body, status, input] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(2),
            Constraint::Length(3),
        ])
        .areas(f.area());
        let name = self
            .room
            .as_ref()
            .and_then(|r| r.info["display_name"].as_str())
            .unwrap_or("Dot");
        f.render_widget(
            Paragraph::new(format!(
                " ● {}   │   {} 条消息    /help 帮助    PgUp/PgDn 滚动    Ctrl+C 退出",
                clean(name),
                self.messages.len()
            ))
            .black()
            .on_cyan()
            .bold(),
            head,
        );
        let mut lines = vec![];
        if self.room.is_none() {
            lines.push(Line::from("  Dot · 终端聊天").cyan().bold());
            lines.push(Line::from(
                "  F5 重试主 Dot    /dots 查看列表    /use ID 选择 Dot",
            ));
            lines.push(Line::from("  请勿在聊天栏粘贴账号凭据。").dark_gray());
        }
        let width = usize::from(body.width.saturating_sub(3)).max(1);
        for m in &self.messages {
            let mine = m["sender"] == "me";
            let who = if mine { "我" } else { name };
            let color = if mine { Color::Green } else { Color::Cyan };
            let stamp = m["created_at"].as_str().unwrap_or("").replace("T", " ");
            let label = format!(
                " {}  {}  {}",
                clean(who),
                clean(&stamp),
                clean(m["id"].as_str().unwrap_or(""))
            );
            lines.push(Line::from(label).fg(color).bold());
            let mut text = clean(m["content"]["text"].as_str().unwrap_or(""));
            if let Some(files) = m["content"]["attachments"].as_array() {
                for a in files {
                    text.push_str(&format!(
                        "\n  ↳ {}  {}",
                        clean(a["name"].as_str().unwrap_or("附件")),
                        clean(a["file_id"].as_str().unwrap_or(""))
                    ));
                }
            }
            if let Some(reactions) = m["reactions"].as_object() {
                for emoji in reactions.values().filter_map(V::as_str) {
                    text.push_str(&format!("  {}", clean(emoji)));
                }
            }
            for line in textwrap::wrap(&text, width) {
                lines.push(Line::from(format!("  {line}")));
            }
            lines.push(Line::default());
        }
        if self.room.is_none()
            && let Some(error) = &self.connection_error
        {
            for part in textwrap::wrap(&clean(error), width) {
                lines.push(Line::from(format!("  {part}")).red());
            }
        }
        if let Some(entries) = &self.directory {
            lines.clear();
            lines.push(
                Line::from("  Dot 目录   ★ 主 Dot    /use ID 选择    Esc 返回")
                    .cyan()
                    .bold(),
            );
            if entries.is_empty() {
                lines.push(Line::from("  未找到可用的 Dot"));
            }
            for row in entries {
                for part in textwrap::wrap(row, width) {
                    lines.push(Line::from(format!("  {part}")));
                }
            }
        }
        if self.help {
            lines = vec![
                " /dots  列出 Dot          /use ID  切换 Dot     /primary  主 Dot",
                " /older 加载上一页        /reply ID 引用回复    /read 标记已读",
                " /attach 文件名   从 DOT_UPLOAD_DIR 添加附件    /clear 清空附件及引用",
                " /react ID 表情   省略表情可取消               /refresh 重新加载",
                " Enter 发送   // 输入开头的斜杠   Esc 关闭帮助    /quit 退出",
            ]
            .into_iter()
            .map(Line::from)
            .collect();
        }
        let h = body.height as usize;
        self.scroll = self.scroll.min(lines.len().saturating_sub(h));
        let end = lines.len() - self.scroll;
        f.render_widget(
            Paragraph::new(lines[end.saturating_sub(h)..end].to_vec()),
            body,
        );
        let mut note = clean(&self.status);
        if let Some(r) = &self.reply {
            note.push_str(&format!("  ↩ {r}"));
        }
        if !self.files.is_empty() {
            note.push_str(&format!("  + {}", self.files.join(", ")));
        }
        f.render_widget(
            Paragraph::new(note).yellow().wrap(Wrap { trim: false }),
            status,
        );
        let mut line = clean(&self.input).replace('\n', "↵");
        let max = input.width.saturating_sub(3) as usize;
        let mut len = Line::from(line.as_str()).width();
        if len > max {
            let mut cut = line.len();
            len = 0;
            for (pos, c) in line.char_indices().rev() {
                let w = Line::from(c.to_string()).width();
                if len + w > max {
                    break;
                }
                len += w;
                cut = pos;
            }
            line = line[cut..].to_string();
        }
        f.render_widget(
            Paragraph::new(line).block(Block::bordered().title(" 消息 · Enter 发送 ")),
            input,
        );
        if input.width > 2 && input.height > 2 {
            f.set_cursor_position((input.x + 1 + len as u16, input.y + 1));
        }
    }
}

async fn open(c: &Client, dot: Option<&str>) -> Result<ResultView> {
    let r = Arc::new(c.room(dot).await.context("连接 Dot 失败")?);
    let p = c
        .history(&r, None, None, None)
        .await
        .context("加载聊天记录失败")?;
    Ok(ResultView::Load(r, p))
}
async fn action(
    c: Arc<Client>,
    cmd: String,
    room: Option<Arc<Room>>,
    before: Option<String>,
    files: Vec<String>,
    reply: Option<String>,
) -> Result<ResultView> {
    if cmd == "/primary" {
        return open(&c, None).await;
    }
    if let Some(id) = cmd.strip_prefix("/use ") {
        return open(&c, Some(id.trim())).await;
    }
    if cmd == "/dots" {
        let list = c.list().await?;
        let rows = list["items"]
            .as_array()
            .context("无效的 Dot 目录")?
            .iter()
            .map(|d| {
                let mark = if d["is_primary"] == true { "★ " } else { "" };
                let name = clean(d["display_name"].as_str().unwrap_or("Dot"));
                let id = clean(d["id"].as_str().unwrap_or(""));
                format!("{mark}{name}    /use {id}")
            })
            .collect();
        return Ok(ResultView::Directory(rows));
    }
    let room = room.context("当前未连接，按 F5 重试主 Dot")?;
    let mut args = json!({});
    let op = match cmd.as_str() {
        "/older" | "/refresh" => {
            let older = cmd == "/older";
            let prev = if older {
                Some(before.as_deref().context("已到最早消息")?)
            } else {
                None
            };
            return Ok(ResultView::History(
                c.history(&room, prev, None, None).await?,
                older,
            ));
        }
        "/read" => {
            args["last_read_at"] = json!(before.context("暂无消息")?);
            "dot_read"
        }
        s if s.starts_with("/react ") => {
            let mut parts = s.split_whitespace().skip(1);
            args["message_id"] = json!(parts.next().context("/react ID [表情]")?);
            if let Some(e) = parts.next() {
                args["emoji"] = json!(e);
            }
            "dot_react"
        }
        s => {
            ensure!(
                !s.starts_with('/') || s.starts_with("//"),
                "未知命令，输入 /help"
            );
            args["text"] = json!(
                s.strip_prefix("//")
                    .map(|t| format!("/{t}"))
                    .unwrap_or_else(|| s.to_owned())
            );
            args["files"] = json!(files.iter().map(|n| json!({"name":n})).collect::<Vec<_>>());
            if let Some(r) = reply {
                args["reply_to"] = json!(r);
            }
            "dot_send"
        }
    };
    let mut v = c.in_room(op, args, &room).await?;
    if op == "dot_send" {
        Ok(ResultView::Sent(v["sent"].take()))
    } else {
        Ok(ResultView::Notice("操作成功".into()))
    }
}

pub async fn run(client: Arc<Client>) -> Result<()> {
    let mut terminal = ratatui::init();
    let _ = crossterm::execute!(std::io::stdout(), EnableBracketedPaste);
    let result = events(client, &mut terminal).await;
    let _ = crossterm::execute!(std::io::stdout(), DisableBracketedPaste);
    ratatui::restore();
    result
}

async fn events(c: Arc<Client>, terminal: &mut ratatui::DefaultTerminal) -> Result<()> {
    let mut view = View {
        status: "连接中…".into(),
        ..View::default()
    };
    let initial = c.clone();
    let mut job = Some(tokio::spawn(async move { open(&initial, None).await }));
    let mut pending = String::new();
    let mut refresh = Instant::now();
    let mut dirty = true;
    let mut background = false;
    let mut opening = true;
    loop {
        if job.as_ref().is_some_and(|j| j.is_finished()) {
            match job.take().unwrap().await? {
                Ok(v) => view.apply(v),
                Err(e) => {
                    if opening && view.room.is_none() {
                        view.connection_error = Some(format!("{e:#}"));
                        view.status = "未连接，按 F5 重试主 Dot 或输入 /dots 查看列表".into();
                    } else {
                        view.status = format!("{e:#}");
                    }
                    if view.input.is_empty() {
                        view.input = std::mem::take(&mut pending);
                    }
                }
            }
            opening = false;
            pending.clear();
            background = false;
            dirty = true;
            refresh = Instant::now() + Duration::from_secs(3);
        }
        if dirty {
            terminal.draw(|f| view.draw(f))?;
            dirty = false;
        }
        if job.is_none()
            && refresh <= Instant::now()
            && let Some(r) = view.room.clone()
        {
            let client = c.clone();
            background = true;
            job = Some(tokio::spawn(async move {
                Ok(ResultView::History(
                    client.history(&r, None, None, None).await?,
                    false,
                ))
            }));
        }
        if !event::poll(Duration::from_millis(60))? {
            tokio::task::yield_now().await;
            continue;
        }
        dirty = true;
        let key = match event::read()? {
            Event::Key(k) if k.kind != KeyEventKind::Release => k,
            Event::Paste(s) => {
                view.input.push_str(&clean(&s));
                continue;
            }
            _ => continue,
        };
        match key.code {
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => break,
            KeyCode::PageUp => view.scroll = view.scroll.saturating_add(8),
            KeyCode::PageDown => view.scroll = view.scroll.saturating_sub(8),
            KeyCode::Esc => {
                view.help = false;
                if view.directory.take().is_some() {
                    view.status.clear();
                    view.scroll = 0;
                }
            }
            KeyCode::F(5) if view.room.is_none() && job.is_none() => {
                view.help = false;
                view.directory = None;
                view.status = "重新连接主 Dot…".into();
                let client = c.clone();
                opening = true;
                job = Some(tokio::spawn(async move { open(&client, None).await }));
            }
            KeyCode::Backspace => {
                view.input.pop();
            }
            KeyCode::Char(ch) => view.input.push(ch),
            KeyCode::Enter => {
                if view.input.trim() == "/quit" {
                    break;
                }
                if job.is_some() && !background {
                    view.status = "请等待当前操作完成".into();
                    continue;
                }
                if background {
                    if let Some(task) = job.take() {
                        task.abort();
                    }
                    background = false;
                }
                if view.room.is_none()
                    && (!view.input.starts_with('/') || view.input.starts_with("//"))
                {
                    view.status = "未发送，草稿已保留。按 F5 重试主 Dot，连接后再按 Enter".into();
                    continue;
                }
                let cmd = std::mem::take(&mut view.input);
                if cmd.trim().is_empty() && view.files.is_empty() {
                    continue;
                }
                match cmd.as_str() {
                    "/help" => {
                        view.help = !view.help;
                        continue;
                    }
                    "/clear" => {
                        view.reply = None;
                        view.files.clear();
                        view.status.clear();
                        continue;
                    }
                    s if s.starts_with("/reply ") => {
                        view.reply = Some(s[7..].trim().to_owned());
                        continue;
                    }
                    s if s.starts_with("/attach ") => {
                        view.files.push(s[8..].trim().to_owned());
                        continue;
                    }
                    _ => {}
                }
                view.help = false;
                opening = cmd == "/primary" || cmd.starts_with("/use ");
                if cmd != "/dots" {
                    view.directory = None;
                }
                if cmd == "/older" {
                    view.scroll = view.scroll.saturating_add(8);
                }
                let cursor = if cmd == "/read" {
                    view.messages
                        .last()
                        .and_then(|m| m["created_at"].as_str())
                        .map(str::to_owned)
                } else {
                    view.before.clone()
                };
                if !cmd.starts_with('/') || cmd.starts_with("//") {
                    pending = cmd.clone();
                }
                view.status = "处理中…".into();
                job = Some(tokio::spawn(action(
                    c.clone(),
                    cmd,
                    view.room.clone(),
                    cursor,
                    view.files.clone(),
                    view.reply.clone(),
                )));
            }
            _ => {}
        }
    }
    if let Some(task) = job {
        task.abort();
    }
    Ok(())
}
