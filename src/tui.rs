//! 终端彩色界面（ratatui）。只是套在核心逻辑外面的一层壳：
//! 读状态、画界面、收键盘、把传输丢到后台线程并显示进度条。

use crate::config::Config;
use crate::device::{probe, MusicDevice};
use crate::folder::TargetFolder;
use crate::ledger::{Ledger, reserve_names};
use crate::model::{DeviceInfo, RemoteSong, Song, UploadReport};
use crate::plan::{build_plan, SkipReason};
use crate::playlist;
use crate::scanner::scan_songs;
use crate::sent::SentLog;
use crate::tag;
use crate::util::{avg_song_size, human, print_report, trunc};
use anyhow::Result;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Gauge, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Terminal;
use std::collections::HashSet;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

enum Msg {
    Progress { cur: usize, total: usize, name: String },
    Done(std::result::Result<UploadReport, String>),
}

struct Job {
    rx: Receiver<Msg>,
    total: usize,
    done: usize,
    current: String,
}

struct App {
    device: Arc<dyn MusicDevice>,
    /// 用户家目录，用于打开按设备分片的账本
    home: std::path::PathBuf,
    watch: std::result::Result<DeviceInfo, String>,
    songs: Vec<Song>,
    sent: SentLog,
    /// 本次传输的账本：start_upload 时打开并烧名，poll_job 完成后 confirm
    ledger: Option<Ledger>,
    /// 每首歌的状态：None 表示本次会传，Some 表示被跳过及原因
    status: Vec<Option<SkipReason>>,
    folder: TargetFolder,
    list_state: ListState,
    marked: HashSet<usize>,
    dedup_removed: usize,
    quit: bool,
    message: String,
    job: Option<Job>,
    /// 上一次传输的详细结果，退出界面后打印出来
    last_report: Option<UploadReport>,
}

impl App {
    fn new(
        device: Arc<dyn MusicDevice>,
        home: std::path::PathBuf,
        sent: SentLog,
        folder: TargetFolder,
        songs: Vec<Song>,
        dedup_removed: usize,
    ) -> Self {
        let watch = probe(device.as_ref());
        let mut list_state = ListState::default();
        if !songs.is_empty() {
            list_state.select(Some(0));
        }
        let mut app = Self {
            device,
            home,
            watch,
            status: vec![None; songs.len()],
            songs,
            sent,
            ledger: None,
            folder,
            list_state,
            marked: HashSet::new(),
            dedup_removed,
            quit: false,
            message: String::new(),
            job: None,
            last_report: None,
        };
        app.recompute();
        app
    }

    fn existing_tracks(&self) -> Vec<crate::model::StoredTrack> {
        match &self.watch {
            Ok(w) => w.tracks(self.folder).to_vec(),
            Err(_) => Vec::new(),
        }
    }

    fn other_tracks(&self) -> Vec<crate::model::StoredTrack> {
        match &self.watch {
            Ok(w) => w.other_tracks(self.folder),
            Err(_) => Vec::new(),
        }
    }

    /// 重算每首歌的状态和默认勾选（已在手表 / 已传过的不勾）
    fn recompute(&mut self) {
        let existing = self.existing_tracks();
        let elsewhere = self.other_tracks();
        let plan = build_plan(self.folder, &self.songs, &existing, &elsewhere, &self.sent, false);
        // 按下标取状态：同名歌不再互相串状态
        self.status = plan.status;
        self.marked = (0..self.songs.len()).filter(|i| self.status[*i].is_none()).collect();
    }

    fn move_sel(&mut self, delta: i32) {
        if self.songs.is_empty() {
            return;
        }
        let cur = self.list_state.selected().unwrap_or(0) as i32;
        let next = (cur + delta).clamp(0, self.songs.len() as i32 - 1) as usize;
        self.list_state.select(Some(next));
    }

    fn toggle(&mut self) {
        if let Some(i) = self.list_state.selected() {
            if !self.marked.remove(&i) {
                self.marked.insert(i);
            }
        }
    }

    fn select_all(&mut self) {
        self.marked.clear();
        for i in 0..self.songs.len() {
            if self.status[i].is_none() {
                self.marked.insert(i);
            }
        }
        self.message = format!("已选中 {} 首待传的歌", self.marked.len());
    }

    fn select_none(&mut self) {
        self.marked.clear();
        self.message = "已全部取消勾选".into();
    }

    fn switch_folder(&mut self, folder: TargetFolder) {
        if self.folder == folder {
            return;
        }
        self.folder = folder;
        self.recompute();
        self.message = format!("目标目录切到 {}（{}）", folder.dir_name(), folder.label());
    }

    fn marked_songs(&self) -> Vec<Song> {
        let mut idx: Vec<usize> = self.marked.iter().copied().collect();
        idx.sort_unstable();
        idx.into_iter().map(|i| self.songs[i].clone()).collect()
    }

    fn start_upload(&mut self) {
        if self.job.is_some() {
            return;
        }
        if self.watch.is_err() {
            self.message = "手表没连上，无法传歌".into();
            return;
        }
        let songs = self.marked_songs();
        if songs.is_empty() {
            self.message = "没有选中的歌，先按空格勾选".into();
            return;
        }

        let existing = self.existing_tracks();
        let elsewhere = self.other_tracks();
        // force = true：勾选就是用户的明确意图，重名会自动改名为 "xxx (2).mp3"
        let plan = build_plan(self.folder, &songs, &existing, &elsewhere, &self.sent, true);
        if plan.send.is_empty() {
            self.message = "这些歌手表上都有了".into();
            return;
        }

        // 空间预检：装不下就别硬传，MTP 中途写满会留下半截文件
        if let Ok(w) = &self.watch {
            if plan.send_bytes() > w.free {
                self.message = format!(
                    "空间不够：要传 {}，手表只剩 {}。先取消勾选几首",
                    human(plan.send_bytes()),
                    human(w.free)
                );
                return;
            }
        }

        // 传输前烧名：每台手表一个账本，分配永不复用的新名字，绕开幽灵条目 bug。
        let serial = match &self.watch {
            Ok(w) => w.serial.clone(),
            Err(_) => {
                self.message = "读不到手表序列号，无法安全传输".into();
                return;
            }
        };
        let mut ledger = match Ledger::open(&self.home, &serial) {
            Ok(l) => l,
            Err(e) => {
                self.message = format!("打开文件名账本失败：{e}");
                return;
            }
        };
        let mut items = plan.send;
        // 无损 / 冷门格式先归一成 MP3，必须在账本烧名之前
        let transcoded = tag::normalize_extensions(&mut items);
        if let Err(e) = reserve_names(&mut ledger, &mut items, self.folder.dir_name()) {
            self.message = format!("分配文件名失败：{e}");
            return;
        }
        let total = items.len();
        let folder = self.folder;
        let (tx, rx) = mpsc::channel();
        let device = Arc::clone(&self.device);
        thread::spawn(move || {
            let mut cb = |cur: usize, all: usize, name: &str| {
                let _ = tx.send(Msg::Progress { cur, total: all, name: name.to_string() });
            };
            let res = device.upload(&items, folder, &mut cb).map_err(|e| e.to_string());
            let _ = tx.send(Msg::Done(res));
        });

        self.job = Some(Job { rx, total, done: 0, current: String::new() });
        self.ledger = Some(ledger);
        self.message = if transcoded > 0 {
            format!("开始传输 {total} 首到 {}（{transcoded} 首先转 MP3）…", folder.dir_name())
        } else {
            format!("开始传输 {total} 首到 {} …", folder.dir_name())
        };
    }

    /// 生成当前目录的歌单：删掉旧清单 → 烧一个新名字 → 后台上传。
    /// 复用传输的 Job 通道，进度条和结果提示都不用另写一套。
    fn start_playlist(&mut self) {
        if self.job.is_some() {
            return;
        }
        let Ok(w) = &self.watch else {
            self.message = "手表没连上，无法生成歌单".into();
            return;
        };
        let tracks = w.tracks(self.folder).to_vec();
        let serial = w.serial.clone();
        let content = playlist::build(&tracks);
        let count = content.lines().count().saturating_sub(1);
        if count == 0 {
            self.message = format!("{} 目录里还没有歌，先把歌传上去", self.folder.dir_name());
            return;
        }
        let old = playlist::generated_names(&tracks);

        let temp = match playlist::write_temp(&content) {
            Ok(t) => t,
            Err(e) => {
                self.message = format!("写入临时歌单失败：{e}");
                return;
            }
        };
        let fingerprint = match crate::scanner::content_fingerprint(temp.path()) {
            Some(f) => f,
            None => {
                self.message = "读取临时歌单失败".into();
                return;
            }
        };
        // 清单也用账本烧名：固定名字重传会被佳明静默丢弃
        let mut ledger = match Ledger::open(&self.home, &serial) {
            Ok(l) => l,
            Err(e) => {
                self.message = format!("打开文件名账本失败：{e}");
                return;
            }
        };
        let title = format!("Ferry {}", self.folder.label());
        let remote_name =
            match ledger.reserve(&title, playlist::EXT, fingerprint, self.folder.dir_name()) {
                Ok(n) => n,
                Err(e) => {
                    self.message = format!("分配歌单文件名失败：{e}");
                    return;
                }
            };
        let item = RemoteSong {
            path: temp.path().to_path_buf(),
            local_name: format!("{title}.{}", playlist::EXT),
            remote_name,
            size: content.len() as u64,
            ext: playlist::EXT.to_string(),
            fingerprint,
        };

        let total = 1;
        let folder = self.folder;
        let (tx, rx) = mpsc::channel();
        let device = Arc::clone(&self.device);
        thread::spawn(move || {
            // 临时文件跟着进线程，传完（离开作用域）自动删
            let _keep_temp = temp;
            let mut cb = |cur: usize, all: usize, name: &str| {
                let _ = tx.send(Msg::Progress { cur, total: all, name: name.to_string() });
            };
            let res = (|| -> std::result::Result<UploadReport, String> {
                if !old.is_empty() {
                    device.remove(folder, &old).map_err(|e| e.to_string())?;
                }
                device.upload(&[item], folder, &mut cb).map_err(|e| e.to_string())
            })();
            let _ = tx.send(Msg::Done(res));
        });

        self.job = Some(Job { rx, total, done: 0, current: String::new() });
        // 歌单不写账本 confirm：它会被反复重新生成、旧清单会被删掉，
        // 记进去会让 ferry verify 把旧清单误报成「丢失」。
        self.ledger = None;
        self.message = format!("生成歌单：{count} 首，正在写入 {}", self.folder.dir_name());
    }

    /// 处理后台线程消息；传完则刷新手表、写已传记录并返回 true
    fn poll_job(&mut self) -> bool {
        let Some(job) = &mut self.job else { return false };
        let mut finished = None;
        loop {
            match job.rx.try_recv() {
                Ok(Msg::Progress { cur, total, name }) => {
                    job.done = cur;
                    job.total = total;
                    job.current = name;
                }
                Ok(Msg::Done(res)) => {
                    finished = Some(res);
                    break;
                }
                Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
            }
        }

        let Some(res) = finished else { return false };

        match res {
            Ok(rep) => {
                // 只有读回哈希校验一致的，才 confirm 进账本 + 写已传记录。
                // 账本记表上真实字节哈希(content_hash)，sent.txt 记原始指纹(fingerprint)。
                if !rep.verified.is_empty() {
                    if let Some(ledger) = self.ledger.as_mut() {
                        for v in &rep.verified {
                            if let Err(e) = ledger.confirm(&v.name, v.content_hash) {
                                self.message = format!("写入账本失败：{e}");
                            }
                        }
                    }
                    let _ = self.sent.add_all(rep.verified.iter().map(|v| v.fingerprint));
                }
                let hash_ok = rep.hash_verified();
                let mismatch = rep.mismatch.len();
                self.message = if rep.is_clean() {
                    format!("传输完成：{hash_ok} 首读回逐字节校验一致")
                } else {
                    format!(
                        "传输结束：读回校验通过 {hash_ok} 首，失败 {} 首，丢失 {} 首，内容不符 {mismatch} 首（按 q 退出后看详情）",
                        rep.fail,
                        rep.missing.len()
                    )
                };
                self.last_report = Some(rep);
            }
            Err(e) => self.message = format!("传输出错：{e}"),
        }
        self.ledger = None;
        self.watch = probe(self.device.as_ref());
        self.recompute();
        true
    }

    fn handle_key(&mut self, code: KeyCode) {
        if self.job.is_some() {
            // 传输中不响应操作，避免和后台线程抢同一个设备句柄
            return;
        }
        match code {
            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => self.quit = true,
            KeyCode::Up | KeyCode::Char('k') => self.move_sel(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_sel(1),
            KeyCode::Char(' ') => self.toggle(),
            KeyCode::Char('a') | KeyCode::Char('A') => self.select_all(),
            KeyCode::Char('n') | KeyCode::Char('N') => self.select_none(),
            KeyCode::Char('p') | KeyCode::Char('P') => self.start_playlist(),
            KeyCode::Char('1') => self.switch_folder(TargetFolder::Music),
            KeyCode::Char('2') => self.switch_folder(TargetFolder::Podcasts),
            KeyCode::Char('3') => self.switch_folder(TargetFolder::Audiobooks),
            KeyCode::Tab => {
                let next = TargetFolder::ALL[(self.folder.index() + 1) % TargetFolder::ALL.len()];
                self.switch_folder(next);
            }
            KeyCode::Char('r') | KeyCode::Char('R') => {
                self.watch = probe(self.device.as_ref());
                self.recompute();
                self.message = "已重新读取手表状态".into();
            }
            KeyCode::Enter => self.start_upload(),
            _ => {}
        }
    }
}

fn folder_tabs(app: &App) -> Line<'static> {
    let mut spans = vec![Span::styled("  目标  ", Style::default().fg(Color::DarkGray))];
    for (i, f) in TargetFolder::ALL.iter().enumerate() {
        let active = *f == app.folder;
        let count = app.watch.as_ref().map(|w| w.track_count(*f)).unwrap_or(0);
        let label = format!(" {} {} ({}) ", i + 1, f.label(), count);
        let style = if active {
            Style::default().bg(Color::Cyan).fg(Color::Black).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        spans.push(Span::styled(label, style));
        spans.push(Span::raw(" "));
    }
    Line::from(spans)
}

fn ui(frame: &mut ratatui::Frame, app: &mut App) {
    let footer_h = if app.job.is_some() { 4 } else { 3 };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Length(8),
            Constraint::Min(6),
            Constraint::Length(footer_h),
        ])
        .split(frame.area());

    let title = Paragraph::new(Line::from(vec![
        Span::styled("  Ferry · 渡 ", Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        Span::styled(
            "— Rust 驱动 · 自动跳过已传 · 重名自动改名",
            Style::default().fg(Color::DarkGray),
        ),
    ]))
    .block(Block::default().borders(Borders::BOTTOM).border_style(Style::default().fg(Color::DarkGray)));
    frame.render_widget(title, chunks[0]);

    let mut watch_lines = Vec::new();
    match &app.watch {
        Ok(w) => {
            let used = w.total.saturating_sub(w.free);
            let avg = avg_song_size(app.songs.iter().map(|s| s.size));
            let can_hold = w.free.checked_div(avg).unwrap_or(0);
            let will_send: u64 = app.marked.iter().map(|&i| app.songs[i].size).sum();
            watch_lines.push(Line::from(vec![
                Span::styled("  状态  ", Style::default().fg(Color::DarkGray)),
                Span::styled("● 已连接  ", Style::default().fg(Color::Green)),
                Span::styled(w.name.clone(), Style::default().fg(Color::White)),
            ]));
            watch_lines.push(Line::from(vec![
                Span::styled("  总容量  ", Style::default().fg(Color::DarkGray)),
                Span::styled(human(w.total), Style::default().fg(Color::Yellow)),
                Span::styled("    已用  ", Style::default().fg(Color::DarkGray)),
                Span::styled(human(used), Style::default().fg(Color::Yellow)),
                Span::styled("    剩余  ", Style::default().fg(Color::DarkGray)),
                Span::styled(human(w.free), Style::default().fg(Color::Green)),
                Span::styled(format!("（还能放约 {can_hold} 首）"), Style::default().fg(Color::DarkGray)),
            ]));
            watch_lines.push(Line::from(vec![
                Span::styled("  本地  ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    format!("{} 首（内容去重跳过 {} 首）", app.songs.len(), app.dedup_removed),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled("    本次勾选  ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    format!("{} 首 / {}", app.marked.len(), human(will_send)),
                    Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
                ),
            ]));
            watch_lines.push(folder_tabs(app));
            watch_lines.push(Line::from(Span::styled(
                format!("  说明  {}：{}", app.folder.dir_name(), app.folder.hint()),
                Style::default().fg(Color::DarkGray),
            )));
        }
        Err(e) => {
            watch_lines.push(Line::from(Span::styled(
                "  ● 未连接手表",
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )));
            watch_lines.push(Line::from(Span::styled(format!("  {e}"), Style::default().fg(Color::DarkGray))));
            watch_lines.push(Line::from(Span::styled(
                "  接好数据线、手表选 MTP 模式、屏幕点允许，然后按 r 重试",
                Style::default().fg(Color::DarkGray),
            )));
            watch_lines.push(folder_tabs(app));
        }
    }
    let watch_widget = Paragraph::new(watch_lines).block(
        Block::default().title(" 手表 ").borders(Borders::ALL).border_style(Style::default().fg(Color::DarkGray)),
    );
    frame.render_widget(watch_widget, chunks[1]);

    let items: Vec<ListItem> = app
        .songs
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let on = app.marked.contains(&i);
            let box_str = if on { "[✓]" } else { "[ ]" };
            let box_style = if on { Style::default().fg(Color::Green) } else { Style::default().fg(Color::DarkGray) };
            let (tag, tag_style) = match app.status[i] {
                None => ("待传", Style::default().fg(Color::Green)),
                Some(r) => (r.label(), Style::default().fg(Color::DarkGray)),
            };
            ListItem::new(Line::from(vec![
                Span::styled(format!(" {box_str} "), box_style),
                Span::styled(trunc(&s.name, 40), Style::default().fg(Color::White)),
                Span::styled(format!("  {}  ", human(s.size)), Style::default().fg(Color::DarkGray)),
                Span::styled(format!("[{}] ", s.source), Style::default().fg(Color::Blue)),
                Span::styled(format!("({tag})"), tag_style),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(
            Block::default()
                .title(format!(
                    " 本地歌曲 · 目标 {} （↑↓ 选择 · 空格 勾选 · a 全选未传 · n 全不选）",
                    app.folder.dir_name()
                ))
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .highlight_style(Style::default().bg(Color::DarkGray).add_modifier(Modifier::BOLD))
        .highlight_symbol(" >> ");
    frame.render_stateful_widget(list, chunks[2], &mut app.list_state);

    if let Some(job) = &app.job {
        let ratio = if job.total == 0 { 0.0 } else { job.done as f64 / job.total as f64 };
        let gauge = Gauge::default()
            .block(Block::default().title(" 传输中 ").borders(Borders::ALL).border_style(Style::default().fg(Color::Cyan)))
            .gauge_style(Style::default().fg(Color::Cyan))
            .ratio(ratio.clamp(0.0, 1.0))
            .label(format!("[{}/{}] {}", job.done, job.total, trunc(&job.current, 36)));
        frame.render_widget(gauge, chunks[3]);
        return;
    }

    let help_text = if app.message.is_empty() {
        "回车 开始传输   1/2/3 或 Tab 切目录   p 生成歌单   r 刷新手表   q 退出".to_string()
    } else {
        format!("{}    |    回车 传输   p 歌单   q 退出", app.message)
    };
    let help = Paragraph::new(help_text)
        .style(Style::default().fg(Color::Yellow))
        .wrap(Wrap { trim: false })
        .block(Block::default().borders(Borders::TOP).border_style(Style::default().fg(Color::DarkGray)));
    frame.render_widget(help, chunks[3]);
}

pub fn run(cfg: &Config, device: Arc<dyn MusicDevice>, sent: SentLog, folder: TargetFolder) -> Result<()> {
    // 扫描放在进全屏界面之前，让用户看到"正在扫描"而不是黑屏等着
    println!("正在扫描本机音乐…（第一次会慢一点，之后有系统缓存会快）");
    let (songs, dedup_removed) = scan_songs(cfg);
    println!("找到 {} 首（内容去重跳过 {} 首），正在连接手表…", songs.len(), dedup_removed);

    enable_raw_mode()?;
    let mut out = std::io::stdout();
    execute!(out, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(out);
    let mut terminal = Terminal::new(backend)?;
    let mut app = App::new(device, cfg.home.clone(), sent, folder, songs, dedup_removed);

    let result = (|| -> Result<()> {
        loop {
            terminal.draw(|f| ui(f, &mut app))?;
            app.poll_job();
            if event::poll(Duration::from_millis(80))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind == KeyEventKind::Press {
                        app.handle_key(key.code);
                    }
                }
            }
            if app.quit {
                break;
            }
        }
        Ok(())
    })();

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;

    // 退出界面后把传输结果留在终端里，方便回头查看哪几首没传成
    if let Some(rep) = &app.last_report {
        print_report(rep, 0);
    }
    result
}
