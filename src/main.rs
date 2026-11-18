//! 命令行入口。核心逻辑都在 lib 里，这里只负责解析参数、组装、调度。

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use ferry::activity::{self, RunLedger};
use ferry::device::{probe, LibMtpDevice};
use ferry::ledger::{Ledger, reserve_names};
use ferry::plan::{build_plan, SkipReason};
use ferry::tag;
use ferry::util::{human, print_report};
use ferry::{Config, MusicDevice, SentLog, TargetFolder, scan_songs, tui};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Parser, Debug)]
#[command(
    name = "ferry",
    about = "Ferry · 把电脑上的东西送进佳明",
    long_about = "Ferry：把电脑上的东西送进佳明。\n\n给它一个文件或一个文件夹，它自己认：\n  歌 → 送进手表\n  跑步记录 → 送进手表\n  成绩单照片 → 认出来，写进佳明账号\n不加东西，就打开彩色界面。",
    version,
    after_help = "怎么用（就这一种）:\n  ferry 歌.mp3            把歌送进手表\n  ferry ~/下载             看一眼里面是什么，该送的送进去\n  ferry 完赛证书.jpg       认出来，写进佳明账号\n  ferry                   （什么都不加）打开界面，看手表上已经有什么\n\n它只做一件事：把东西送进佳明。\n装不下、格式不对、要开会员的，它会当场直说，不让你猜。\n\n更细的开关（一般用不到）: ferry scan / send / verify / clean / run --help"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// 要送进佳明的东西：文件或文件夹，可以给多个
    #[arg(value_name = "东西")]
    things: Vec<PathBuf>,

    /// 只扫这个目录（可多次指定；不写则扫整个家目录）
    #[arg(long, value_name = "路径", global = true, hide = true)]
    dir: Vec<PathBuf>,

    /// 目标目录: music | podcasts | audiobooks（默认 music）
    #[arg(long, value_name = "目录", default_value = "music", global = true, hide = true)]
    folder: String,

    /// 忽略「已传过 / 已在手表」，重传（自动换名避开冲突）
    #[arg(long, global = true, hide = true)]
    force: bool,

    /// clean 时确认真的删除（不加只看预览）
    #[arg(long, short = 'y', global = true, hide = true)]
    yes: bool,

    /// 成绩单上没印日期时，用它补一个（2026-10-18）
    #[arg(long, value_name = "日期", global = true)]
    date: Option<chrono::NaiveDate>,

    /// 成绩单上没印起跑时间时，用它补一个（07:30）
    #[arg(long, value_name = "时刻", global = true)]
    start: Option<chrono::NaiveTime>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// 只扫描本地音乐，列出清单
    #[command(hide = true)]
    Scan,
    /// 读取手表容量与三个目录的内容
    #[command(hide = true)]
    Info,
    /// 预览：这次会传哪些、跳过哪些（不改动手表）
    #[command(hide = true)]
    Plan,
    /// 真正开始传输
    #[command(hide = true)]
    Send,
    /// 把当前目录里已有的歌生成一个 .m3u8 歌单（旧清单会被替换掉）
    #[command(hide = true)]
    Playlist,
    /// 主动巡检：把传过的歌从手表读回，重新校验内容是否完好
    #[command(hide = true)]
    Verify,
    /// 预览某个目录里的文件（要删加 --yes）
    #[command(hide = true)]
    Clean,
    /// 运动数据：把咕咚 / 数字心动 / Keep 的旧记录摆渡进佳明
    #[command(hide = true, subcommand)]
    Run(RunCmd),
}

#[derive(Subcommand, Debug)]
enum RunCmd {
    /// 整理成一个文件夹，可一次拖进 Garmin Connect 网页
    Import {
        /// 文件或文件夹（可多个），会自动一层层翻
        #[arg(value_name = "路径")]
        paths: Vec<PathBuf>,
        /// 输出到哪儿（默认 ~/.ferry/runs/ready）
        #[arg(long, value_name = "目录")]
        out: Option<PathBuf>,
    },
    /// 转成 FIT 写进手表，拔线重启后能在「历史」里翻到
    Watch {
        #[arg(value_name = "路径")]
        paths: Vec<PathBuf>,
    },
    /// 直接上传到 Garmin Connect（需先 ferry run login）
    Connect {
        #[arg(value_name = "路径")]
        paths: Vec<PathBuf>,
        /// 只看看要传哪些，不真传
        #[arg(long)]
        dry_run: bool,
    },
    /// 登录 Garmin Connect，把登录态存在本地
    Login {
        /// 账号邮箱；不写就交互式问
        #[arg(long, value_name = "邮箱")]
        user: Option<String>,
        /// 区域：cn（默认）或 global
        #[arg(long, value_name = "区域")]
        region: Option<String>,
        /// 从标准输入读一行当密码（给脚本用；手动登录别加这个，密码会留在命令历史里）
        #[arg(long)]
        password_stdin: bool,
    },
    /// 看一眼运动数据账本
    Status,
    /// 导不出文件时：把记录抄成清单，照着在 Connect 里手动录入
    Manual {
        /// 汇总表或文字清单（csv / txt / md 都行）；不写就从粘贴板往终端里贴
        #[arg(value_name = "文件")]
        file: Option<PathBuf>,
        /// 清单写到哪儿（默认 ~/.ferry/runs/manual-checklist.md）
        #[arg(long, value_name = "路径")]
        out: Option<PathBuf>,
    },
    /// 从成绩单图片里认出马拉松记录（本机识别，不上传图片）
    ///
    /// 也可以只写 `ferry run cert --upload`：不再识别，直接把之前认出来的那几场
    /// 写进 Connect。
    Cert {
        /// 成绩单图片，可以一次给多张
        #[arg(value_name = "图片", required_unless_present_any = ["text", "upload"])]
        images: Vec<PathBuf>,
        /// 已经有识别好的文字时，直接给文本文件，跳过识别
        #[arg(long, value_name = "文件")]
        text: Option<PathBuf>,
        /// 顺手写进 Garmin Connect（要先用 ferry run login 登录；传过的不再传）
        #[arg(long)]
        upload: bool,
        /// 只看看认出什么，不保存也不上传
        #[arg(long)]
        dry_run: bool,
    },
    /// 保存佳明官方 Personal API 密钥（只读接口，用来核对数据）
    Key {
        /// 密钥；不写就交互式输入（不回显）
        #[arg(value_name = "密钥")]
        key: Option<String>,
    },
    /// 用官方的只读接口核对：成绩单里那几场，到底进 Connect 了没有
    Check {
        /// 只查这个日期之后（默认覆盖成绩单里最早的一场）
        #[arg(long, value_name = "日期")]
        from: Option<String>,
        /// 只查到这天为止（默认覆盖最晚的一场）
        #[arg(long, value_name = "日期")]
        to: Option<String>,
    },
}

fn main() {
    // 报错只说人话：不加 "Error:" 前缀，也不打一串技术链条。
    if let Err(e) = real_main() {
        eprintln!("\n{e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();

    let folder = TargetFolder::parse(&cli.folder)
        .ok_or_else(|| anyhow::anyhow!(
            "不认识的目录: {}（可选 music / podcasts / audiobooks）", cli.folder
        ))?;

    let cfg = Config::discover(cli.dir.clone());
    let state_dir = cfg.home.join(ferry::config::APP_DIR_NAME);
    let device: Arc<dyn MusicDevice> = Arc::new(LibMtpDevice);
    let sent = SentLog::load(SentLog::default_path(&cfg.home));
    if sent.bad_lines() > 0 {
        eprintln!("提示：已传记录里有 {} 行损坏已忽略，可删除 ~/.ferry/sent.txt 重建", sent.bad_lines());
    }

    let is_send = matches!(cli.command, Some(Command::Send));

    // 丢东西进来（不带子命令）：看它是什么，送它去该去的地方
    if cli.command.is_none() && !cli.things.is_empty() {
        return send_things(&cli, &state_dir, device, sent, folder);
    }

    match cli.command {
        None => {
            // 不在终端里（被脚本调、双击运行）就别开全屏界面，画不出来还让人懵
            if !std::io::stdout().is_terminal() {
                use clap::CommandFactory;
                Cli::command().print_help()?;
                println!();
                return Ok(());
            }
            tui::run(&cfg, device.clone(), sent, folder)?
        }
        Some(Command::Scan) => {
            let (songs, removed) = scan_songs(&cfg);
            let total: u64 = songs.iter().map(|s| s.size).sum();
            println!("找到 {} 首音乐（内容去重跳过 {} 首，共 {}）：", songs.len(), removed, human(total));
            for s in &songs {
                println!("  {:>8}  {}", s.size_label(), s.name);
            }
        }
        Some(Command::Info) => {
            let w = probe(device.as_ref()).map_err(ask_for_watch)?;
            println!("手表: {}", w.name);
            println!("总容量: {}    剩余: {}", human(w.total), human(w.free));
            println!("可再放约 {} 首（按 8MB/首 估）", w.free / (8 * 1024 * 1024));
            for f in &w.folders {
                println!(
                    "  {:<10} {:>4} 首   {}",
                    f.folder.dir_name(),
                    f.tracks.len(),
                    human(f.tracks.iter().map(|t| t.size).sum())
                );
            }
        }
        Some(Command::Verify) => {
            let w = probe(device.as_ref()).map_err(ask_for_watch)?;
            let ledger = Ledger::open(&cfg.home, &w.serial)?;
            let targets = ledger.confirmed_targets();
            if targets.is_empty() {
                println!("账本里还没有校验通过的记录。先用 send 传几首歌，再来巡检。");
                return Ok(());
            }
            println!("开始巡检 {} 首（从手表读回逐字节校验，稍候）…", targets.len());
            let mut last = 0usize;
            let report = device.verify(&targets, &mut |cur, all, name| {
                if cur != last {
                    println!("[{cur}/{all}] {name}");
                    last = cur;
                }
            })?;
            ferry::util::print_verify_report(&report);
            if !report.is_clean() {
                return Err(anyhow::anyhow!(
                    "巡检发现问题：丢失 {} 首，内容不符 {} 首，无法读回 {} 首",
                    report.missing.len(),
                    report.corrupt.len(),
                    report.unreadable.len()
                ));
            }
        }
        Some(Command::Playlist) => {
            let info = probe(device.as_ref()).map_err(ask_for_watch)?;
            let tracks = info.tracks(folder);
            let content = ferry::playlist::build(tracks);
            let count = content.lines().count().saturating_sub(1);
            if count == 0 {
                println!("{} 目录里还没有歌，先把歌传上去，再来生成歌单。", folder.dir_name());
                return Ok(());
            }

            // 旧清单一律先删：清单每次内容都会变，不删就在手表里越堆越多
            let old = ferry::playlist::generated_names(tracks);
            if !old.is_empty() {
                let removed = device
                    .remove(folder, &old)
                    .map_err(|e| anyhow::anyhow!("删除旧歌单失败：{e}"))?;
                println!("先清掉 {removed} 个旧歌单");
            }

            let temp = ferry::playlist::write_temp(&content)?;
            let fingerprint = ferry::scanner::content_fingerprint(temp.path())
                .ok_or_else(|| anyhow::anyhow!("读取临时歌单失败"))?;

            // 清单也用账本烧名：佳明的幽灵条目规则对任何文件都生效，
            // 用固定名字重传会被静默丢弃。
            let mut ledger = Ledger::open(&cfg.home, &info.serial)?;
            let title = format!("Ferry {}", folder.label());
            let remote_name =
                ledger.reserve(&title, ferry::playlist::EXT, fingerprint, folder.dir_name())?;

            let item = ferry::model::RemoteSong {
                path: temp.path().to_path_buf(),
                local_name: format!("{title}.{}", ferry::playlist::EXT),
                remote_name: remote_name.clone(),
                size: content.len() as u64,
                ext: ferry::playlist::EXT.to_string(),
                fingerprint,
            };

            println!("生成歌单：{count} 首 -> {remote_name}");
            let report = device.upload(&[item], folder, &mut |_, _, _| {})?;
            print_report(&report, 1);
            if report.verified.is_empty() {
                return Err(anyhow::anyhow!("歌单没能确认写入手表"));
            }
            // 故意不 confirm 进账本：歌单会反复重生成、旧的会被删掉，
            // 记进去会让 ferry verify 把旧清单误报成「丢失」。
            println!("完成。手表的 {} 目录里应该能看到这个歌单了。", folder.dir_name());
        }
        Some(Command::Clean) => {
            let info = probe(device.as_ref()).map_err(ask_for_watch)?;
            let tracks = info.tracks(folder);
            if tracks.is_empty() {
                println!("{} 目录是空的，没什么可删。", folder.dir_name());
                return Ok(());
            }
            let bytes: u64 = tracks.iter().map(|t| t.size).sum();
            println!(
                "{}（{}）里有 {} 个文件 / {}：",
                folder.dir_name(),
                folder.label(),
                tracks.len(),
                human(bytes)
            );
            for t in tracks.iter().take(20) {
                println!("  {:>9}  {}", human(t.size), t.name);
            }
            if tracks.len() > 20 {
                println!("  …… 还有 {} 个", tracks.len() - 20);
            }
            if !cli.yes {
                println!("\n这是预览，**什么都没删**。确认要清空这个目录，就在命令后加 --yes");
                return Ok(());
            }
            let names: Vec<String> = tracks.iter().map(|t| t.name.clone()).collect();
            let n = device.remove(folder, &names).map_err(|e| anyhow::anyhow!("删除失败：{e}"))?;
            println!("\n已删除 {n} 个文件，释放 {}", human(bytes));
        }
        Some(Command::Run(action)) => match action {
            RunCmd::Import { paths, out } => {
                if paths.is_empty() {
                    anyhow::bail!("告诉我要整理哪个文件夹，例如：ferry run import ~/Downloads/咕咚");
                }
                let out_dir = out.unwrap_or_else(|| state_dir.join("runs").join("ready"));
                let mut ledger = RunLedger::load(RunLedger::default_path(&state_dir));
                if ledger.bad_lines() > 0 {
                    eprintln!("提示：运动账本里有 {} 行损坏已忽略", ledger.bad_lines());
                }
                let outcome = activity::import(&paths, &out_dir, &mut ledger, "ready", cli.force)?;
                ferry::util::print_import_report(&outcome);
                if outcome.kept.is_empty() {
                    if outcome.already.is_empty() {
                        return Err(anyhow::anyhow!("没有可导入的运动记录"));
                    }
                    println!("这些都是之前导过的，没有新增。要重新生成，加 --force。");
                }
            }
            RunCmd::Watch { paths } => {
                if paths.is_empty() {
                    anyhow::bail!("告诉我要导哪些文件，例如：ferry run watch ~/Downloads/咕咚");
                }
                let info = probe(device.as_ref()).map_err(ask_for_watch)?;
                let mut ledger = RunLedger::load(RunLedger::default_path(&state_dir));
                let prep = activity::prepare(&paths, &ledger, "watch", cli.force)?;
                let outcome_like = report_prepare(&prep);
                if prep.kept.is_empty() {
                    println!("没有需要写进手表的运动记录（{outcome_like}）");
                    return Ok(());
                }
                let dir = state_dir.join("runs").join("fit");
                let serial = serial_hash(&info.serial);
                let files = activity::write_fit(&prep.kept, &dir, serial)?;
                println!("为 {} 次运动生成 FIT，开始写入手表…", files.len());
                let rep = device.push_activities(&files, &mut |cur, all, name| {
                    println!("[{cur}/{all}] {name}");
                })?;
                ferry::util::print_activity_push(&rep, files.len());
                let failed: std::collections::HashSet<String> =
                    rep.failed.iter().map(|(n, _)| n.clone()).collect();
                for (act, f) in prep.kept.iter().zip(files.iter()) {
                    if let Some(n) = f.file_name().and_then(|x| x.to_str()) {
                        if !failed.contains(n) {
                            ledger.record(act, "watch", n)?;
                        }
                    }
                }
                println!("\n拔掉数据线，把手表重启一次，然后在「历史 / 活动」里就能看到这些记录了。");
            }
            RunCmd::Connect { paths, dry_run } => {
                if paths.is_empty() {
                    anyhow::bail!("告诉我要传哪些文件，例如：ferry run connect ~/.ferry/runs/ready");
                }
                let mut ledger = RunLedger::load(RunLedger::default_path(&state_dir));
                let prep = activity::prepare(&paths, &ledger, "connect", cli.force)?;
                println!("待上传：{} 次运动（{}）", prep.kept.len(), report_prepare(&prep));
                if prep.kept.is_empty() {
                    return Ok(());
                }
                if dry_run {
                    for a in prep.kept.iter().take(30) {
                        println!("  将上传  {}  ← {}", a.brief(), a.source.display());
                    }
                    println!("\n这是预演，什么都没传。去掉 --dry-run 才真的上传。");
                    return Ok(());
                }
                let dir = state_dir.join("runs").join("ready");
                let written = activity::write_ready(&prep.kept, &dir)?;
                let client = ferry::connect::Client::load(&state_dir)?;
                let rep = client.upload_files(&written, &mut |cur, all, name| {
                    println!("[{cur}/{all}] {name}");
                })?;
                println!(
                    "\n上传完成：成功 {} 个，失败 {} 个，跳过 {} 个（已存在）",
                    rep.ok,
                    rep.failed.len(),
                    rep.skipped
                );
                for (name, why) in &rep.failed {
                    println!("  失败  {name} —— {why}");
                }
                if rep.failed.is_empty() {
                    for (act, f) in prep.kept.iter().zip(written.iter()) {
                        if let Some(n) = f.file_name().and_then(|x| x.to_str()) {
                            ledger.record(act, "connect", n)?;
                        }
                    }
                    println!("已记进账本，下次不会重复上传。");
                }
            }
            RunCmd::Login { user, region, password_stdin } => {
                let password = if password_stdin {
                    let mut line = String::new();
                    std::io::stdin().read_line(&mut line)?;
                    Some(line.trim_end_matches(['\r', '\n']).to_string())
                } else {
                    None
                };
                let client = ferry::connect::Client::login(&state_dir, user, region, password)?;
                println!("登录成功：{}（{}）", client.display_name(), client.region_label());
                println!("账号数据页：{}", client.base_url());
                println!("登录态已存在 ~/.ferry/connect.json，下次不用再登。");
            }
            RunCmd::Manual { file, out } => {
                let text = match file {
                    Some(p) => {
                        let bytes = std::fs::read(&p)
                            .with_context(|| format!("读不了 {}", p.display()))?;
                        ferry::activity::manual::decode_text(&bytes)
                    }
                    None => {
                        println!("把咕咚里的记录一行一条粘进来，粘完按 Ctrl-D 结束。");
                        println!("例：2025-03-16 07:40 跑步 10.00 km 1:02:30");
                        println!("   2025-04-02 06:10 半程马拉松 21.10km 1小时52分30秒\n");
                        std::io::read_to_string(std::io::stdin())?
                    }
                };

                let parsed = ferry::activity::manual::parse(&text);
                if !parsed.bad.is_empty() {
                    println!("这些行没看懂，已跳过（缺日期/距离/时长的会列在这里）：");
                    for (line, why) in parsed.bad.iter().take(10) {
                        println!("  - {why}：{line}");
                    }
                    if parsed.bad.len() > 10 {
                        println!("  …… 还有 {} 行", parsed.bad.len() - 10);
                    }
                    println!();
                }
                if parsed.runs.is_empty() {
                    return Err(anyhow::anyhow!(
                        "一条都没认出来。每行至少要有「日期 + 距离 + 时长」，例：2025-03-16 07:40 跑步 10km 1:02:30"
                    ));
                }

                let md = ferry::activity::manual::render(&parsed.runs);
                let path = out.unwrap_or_else(|| state_dir.join("runs").join("manual-checklist.md"));
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(&path, &md)?;

                let total_km: f64 = parsed.runs.iter().map(|r| r.km()).sum();
                let total_secs: u32 = parsed.runs.iter().map(|r| r.duration_secs).sum();
                println!(
                    "清单生成好了：{} 条，合计 {:.2} km，{}。",
                    parsed.runs.len(),
                    total_km,
                    ferry::activity::manual::format_duration(total_secs)
                );
                println!("存在：{}", path.display());
                println!("\n打开它，按顺序往 Connect 里填就行：connect.garmin.cn → 右上「+」→ 手动添加活动。");
            }
            RunCmd::Cert { images, text, upload, dry_run } => {
                let (date, start) = (cli.date, cli.start);
                let mut certs: Vec<ferry::cert::Certificate> = Vec::new();

                // 先确认登录态：不然认完一堆图、清单都写好了才发现没登录，白等一场
                let client = if upload && !dry_run {
                    Some(ferry::connect::Client::load(&state_dir)?)
                } else {
                    None
                };

                if let Some(t) = &text {
                    let bytes = std::fs::read(t)
                        .with_context(|| format!("读不了 {}", t.display()))?;
                    let raw = ferry::activity::manual::decode_text(&bytes);
                    let rows: Vec<String> = raw
                        .lines()
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty())
                        .collect();
                    let one = ferry::cert::extract(&rows, &short_name(t), date, start)?;
                    println!("认出：{}", one.summary());
                    certs.push(one);
                }

                for img in &images {
                    println!("正在识别 {} …", img.display());
                    let lines = ferry::cert::ocr_image(&state_dir, img)?;
                    if lines.is_empty() {
                        println!("  这张图里没读到文字，跳过");
                        continue;
                    }
                    let rows = ferry::cert::group_rows(&lines);
                    match ferry::cert::extract(&rows, &short_name(img), date, start) {
                        Ok(one) => {
                            println!("  ✓ {}", one.summary());
                            certs.push(one);
                        }
                        Err(e) => println!("  ✗ {} —— {e:#}", img.display()),
                    }
                }

                if certs.is_empty() {
                    // `ferry run cert --upload`：不给图片，就是把之前认出来的那几场写进去
                    if upload && images.is_empty() && text.is_none() {
                        certs = ferry::cert::load_store(&state_dir);
                        if certs.is_empty() {
                            return Err(anyhow::anyhow!(
                                "还没有认过任何成绩单。先跑 ferry run cert <成绩单图片>"
                            ));
                        }
                        println!("不再识别，把已经认出来的 {} 场写进 Connect：", certs.len());
                        for c in &certs {
                            println!("  · {}", c.summary());
                        }
                    } else {
                        return Err(anyhow::anyhow!(
                            "一张都没认出来。确认图片里能看清「日期、项目、净计时成绩」这三样"
                        ));
                    }
                }
                if dry_run {
                    println!("\n（--dry-run：只识别，没保存也没上传）");
                    for c in &certs {
                        println!("{}", c.summary());
                    }
                    return Ok(());
                }

                for c in &certs {
                    ferry::cert::upsert(&state_dir, c)?;
                }
                let all = ferry::cert::load_store(&state_dir);
                let md = ferry::cert::render_checklist(&all);
                let path = state_dir.join("runs").join("races-checklist.md");
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                std::fs::write(&path, &md)?;
                println!("\n清单已更新：{}（累计 {} 场）", path.display(), all.len());

                if let Some(client) = client {
                    // 以磁盘上的状态为准：这次刚识别的记录里没有「已写入」，
                    // 但同一场上次可能已经传过了，不能再传一遍。
                    let known = ferry::cert::load_store(&state_dir);
                    let (mut done, mut skipped, mut failed) = (0usize, 0usize, 0usize);
                    for c in &certs {
                        let before = known.iter().find(|x| x.is_same_race(c));
                        if let Some(b) = before {
                            if b.is_uploaded() && !cli.force {
                                let id = b.activity_id.as_deref().unwrap_or("-");
                                println!(
                                    "跳过（已在 Connect 里，编号 {id}）：{} {}",
                                    c.date.format("%Y-%m-%d"),
                                    c.race
                                );
                                skipped += 1;
                                continue;
                            }
                        }

                        let t = c
                            .start_time
                            .or_else(|| chrono::NaiveTime::from_hms_opt(8, 0, 0))
                            .unwrap();
                        let act = ferry::connect::ManualActivity {
                            name: c.race.clone(),
                            start_local: c.date.and_time(t),
                            distance_m: c.distance_m,
                            duration_secs: c.duration_secs,
                            type_key: "running".to_string(),
                            description: format!(
                                "由成绩单导入 · {} · 净成绩 {}",
                                c.source,
                                ferry::activity::manual::format_duration(c.duration_secs)
                            ),
                        };
                        print!("写入 Connect：{} … ", c.race);
                        match client.add_manual_activity(&act) {
                            Ok(r) => {
                                println!("{}", r.note);
                                let id = r.id.map(|v| v.to_string());
                                ferry::cert::mark_uploaded(
                                    &state_dir,
                                    c.date,
                                    c.distance_m,
                                    id.as_deref(),
                                )?;
                                done += 1;
                            }
                            Err(e) => {
                                println!("失败（{e:#}）");
                                failed += 1;
                            }
                        }
                    }

                    if done > 0 {
                        let fresh = ferry::cert::load_store(&state_dir);
                        std::fs::write(&path, ferry::cert::render_checklist(&fresh))?;
                    }
                    println!(
                        "\n写入结果：成功 {done} 条，已有跳过 {skipped} 条，失败 {failed} 条。"
                    );
                    if failed > 0 {
                        println!(
                            "失败的照着清单在网页上填一次就行：{}",
                            ferry::util::pretty_path(&path)
                        );
                    } else if skipped > 0 || done > 0 {
                        println!(
                            "想核对一下：ferry run check（用官方只读接口看这几场在不在）"
                        );
                    }
                } else {
                    println!("想直接写进 Connect：加 --upload（需先 ferry run login）");
                }
            }
            RunCmd::Key { key } => {
                let key = match key {
                    Some(k) => k,
                    None => rpassword::prompt_password(
                        "粘贴佳明 Personal API 密钥（输入时不显示）: ",
                    )
                    .context("读取密钥失败")?,
                };
                ferry::personal::Client::save_key(&state_dir, &key)?;
                println!("密钥已保存：{}", ferry::personal::key_path(&state_dir).display());

                let mut client = ferry::personal::Client::open(&state_dir)?;
                let today = chrono::Local::now().date_naive();
                let since = today - chrono::Duration::days(30);
                let acts = client.activities(since, today)?;
                println!("验证通过：近 30 天读到 {} 条活动。", acts.len());
                println!("\n下一步可以跑：ferry run check（核对成绩单里的比赛是否已录入）");
            }
            RunCmd::Check { from, to } => {
                let certs = ferry::cert::load_store(&state_dir);
                if certs.is_empty() {
                    return Err(anyhow::anyhow!(
                        "还没有成绩单记录。先跑 ferry run cert <成绩单图片>，再来核对"
                    ));
                }
                let parse = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d");
                let earliest = certs.iter().map(|c| c.date).min().unwrap();
                let latest = certs.iter().map(|c| c.date).max().unwrap();
                let from_d = match from.as_deref() {
                    Some(s) => parse(s).map_err(|_| anyhow::anyhow!("--from 要写成 2026-09-01"))?,
                    None => earliest - chrono::Duration::days(1),
                };
                let to_d = match to.as_deref() {
                    Some(s) => parse(s).map_err(|_| anyhow::anyhow!("--to 要写成 2026-10-01"))?,
                    None => latest + chrono::Duration::days(1),
                };
                if from_d > to_d {
                    return Err(anyhow::anyhow!("--from 比 --to 还晚"));
                }

                let mut client = ferry::personal::Client::open(&state_dir)?;
                let acts = client.activities(from_d, to_d)?;
                let rows = ferry::personal::reconcile(&certs, &acts);

                println!(
                    "\n官方接口核对（只读）· {} ~ {} · 这段时间共有 {} 条活动\n",
                    from_d.format("%Y-%m-%d"),
                    to_d.format("%Y-%m-%d"),
                    acts.len()
                );
                let mut missing = 0usize;
                for r in &rows {
                    let head = format!(
                        "{} {}",
                        r.cert.date.format("%Y-%m-%d"),
                        r.cert.race
                    );
                    match &r.found {
                        Some(a) => println!(
                            "  ✓ {head}\n      Connect 里已有：{} · {:.2} km · {} · 编号 {}",
                            a.clock(),
                            a.km(),
                            ferry::activity::manual::format_duration(a.duration_secs as u32),
                            a.id
                        ),
                        None => {
                            missing += 1;
                            println!("  ✗ {head}\n      还没录入");
                        }
                    }
                }

                let ok = rows.len() - missing;
                println!("\n{ok}/{} 场已经在 Connect 里。", rows.len());
                if missing > 0 {
                    println!(
                        "还差的这几场：网页版 connect.garmin.cn → 右上「+」→ 手动添加活动，\n\
                         照 {} 里那张表填，填完再跑一次 ferry run check 确认。",
                        state_dir.join("runs/races-checklist.md").display()
                    );
                }
            }
            RunCmd::Status => {
                let ledger = RunLedger::load(RunLedger::default_path(&state_dir));
                if ledger.is_empty() {
                    println!("运动账本还是空的。先跑一次 ferry run import <文件夹>。");
                    return Ok(());
                }
                println!("运动账本：{} 条记录", ledger.len());
                let mut by_channel: std::collections::BTreeMap<&str, usize> = Default::default();
                for r in ledger.records() {
                    *by_channel.entry(r.channel.as_str()).or_default() += 1;
                }
                for (ch, n) in by_channel {
                    println!("  {ch:<8} {n} 次");
                }
                println!("\n最近 10 条：");
                for r in ledger.records().iter().rev().take(10) {
                    let t = chrono::DateTime::from_timestamp(r.start, 0)
                        .map(|d| d.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
                        .unwrap_or_else(|| r.start.to_string());
                    println!(
                        "  {t}  {:.2} km  {}  {}",
                        f64::from(r.distance) / 1000.0,
                        r.name,
                        r.channel
                    );
                }
            }
        },
        Some(Command::Plan) | Some(Command::Send) => {
            ship_music(&cfg, device, sent, folder, cli.force, !is_send)?;
        }
    }
    Ok(())
}

/// 把本地音乐送进手表。命令行和「丢个文件夹进来」都走这一条。
fn ship_music(
    cfg: &Config,
    device: Arc<dyn MusicDevice>,
    sent: SentLog,
    folder: TargetFolder,
    force: bool,
    dry_run: bool,
) -> Result<()> {
    {
            let (songs, removed) = scan_songs(cfg);
            println!("本地 {} 首（内容去重跳过 {removed} 首）", songs.len());

            let info = probe(device.as_ref()).map_err(ask_for_watch)?;

            let mut plan = build_plan(
                folder,
                &songs,
                info.tracks(folder),
                &info.other_tracks(folder),
                &sent,
                force,
            );
            println!(
                "目标目录: {}（{}）  已跳过 {} 首，待传 {} 首 / {}",
                folder.dir_name(),
                folder.label(),
                plan.skipped.len(),
                plan.send.len(),
                human(plan.send_bytes())
            );
            if plan.skip_count(SkipReason::OnWatch) > 0
                || plan.skip_count(SkipReason::OnWatchOther) > 0
                || plan.skip_count(SkipReason::SentBefore) > 0
            {
                println!(
                    "  跳过明细: 手表本目录已有 {} 首，其他目录已有 {} 首，已传过 {} 首",
                    plan.skip_count(SkipReason::OnWatch),
                    plan.skip_count(SkipReason::OnWatchOther),
                    plan.skip_count(SkipReason::SentBefore)
                );
            }
            if plan.send_bytes() > info.free {
                println!(
                    "⚠ 手表剩余空间只有 {}，装不下这么多，建议分批传。",
                    human(info.free)
                );
            }
            for (name, reason) in plan.skipped.iter().take(5) {
                println!("  跳过[{}] {}", reason.label(), name);
            }
            if plan.skipped.len() > 5 {
                println!("  …… 还有 {} 首被跳过", plan.skipped.len() - 5);
            }
            if plan.skip_count(SkipReason::SentBefore) > 0 && !force {
                println!("提示: 想重传被记为「已传过」的歌，加 --force");
            }

            if dry_run {
                for item in &plan.send {
                    let rename = if item.remote_name != item.local_name {
                        format!("  ->  {}", item.remote_name)
                    } else {
                        String::new()
                    };
                    let trans = if tag::needs_transcode(&item.ext) {
                        "  [无损，传前转 MP3]"
                    } else {
                        ""
                    };
                    println!("  待传 {} ({}){rename}{trans}", item.local_name, human(item.size));
                }
                return Ok(());
            }

            if plan.send.is_empty() {
                println!("没有需要传的歌。");
                return Ok(());
            }

            // 无损 / 冷门格式先归一成 MP3：文件名和 MTP 文件类型都得按 mp3 算。
            // 必须在账本烧名之前做，否则会烧出「名字还是 .flac、内容已是 MP3」的怪文件。
            let transcoded = tag::normalize_extensions(&mut plan.send);
            if transcoded > 0 {
                println!("其中 {transcoded} 首是无损/冷门格式，会先转成 192k MP3 再传");
            }

            // 传输前先给每首歌烧一个永不复用的新名字（借鉴 pelican 的账本）。
            // 这样即使歌被删过、名字在手表上"出现过"，也不会撞上幽灵条目 bug。
            let mut ledger = Ledger::open(&cfg.home, &info.serial)?;
            reserve_names(&mut ledger, &mut plan.send, folder.dir_name())?;

            let total = plan.send.len();
            let mut last = 0usize;
            let report = device.upload(&plan.send, folder, &mut |cur, all, name| {
                if cur != last {
                    println!("[{cur}/{all}] {name}");
                    last = cur;
                }
            })?;
            print_report(&report, total);

            // 只有读回哈希校验一致的，才算真正成功：confirm 进账本 + 记进已传记录。
            // 账本记「表上真实字节哈希」(content_hash) 供 verify 巡检比对；
            // sent.txt 记「原始文件指纹」(fingerprint) 供跨目录内容去重。两者不能混用。
            let mut sent = sent;
            if !report.verified.is_empty() {
                for v in &report.verified {
                    ledger.confirm(&v.name, v.content_hash)?;
                }
                sent.add_all(report.verified.iter().map(|v| v.fingerprint))?;
            }
        }
    Ok(())
}

/// 「丢东西进来」的唯一入口：看清是什么，送它去该去的地方。
///
/// 每一步各自兜错：一件事没成，不该把其余几件也一起停下。
fn send_things(
    cli: &Cli,
    state_dir: &Path,
    device: Arc<dyn MusicDevice>,
    sent: SentLog,
    folder: TargetFolder,
) -> Result<()> {
    let things = &cli.things;
    let force = cli.force;
    let c = ferry::route::survey(things);
    println!("看了一眼：{}。", c.say());
    if !c.has_work() {
        anyhow::bail!(
            "这里没有能送进佳明的东西。\n\
             我认三种：歌（mp3 / flac / m4a…）、跑步记录（gpx / tcx / fit / zip）、成绩单照片（jpg / png）。"
        );
    }

    let mut trouble: Vec<&str> = Vec::new();
    let mut waiting_watch = false;
    let mut waiting_login = false;

    if c.music > 0 {
        println!("\n— 歌 —");
        // 只扫给的那几个地方，不顺手把整个家目录翻一遍
        let music_cfg = Config::discover(things.to_vec());
        if let Err(e) = ship_music(&music_cfg, device.clone(), sent, folder, force, false) {
            println!("没送成：{e:#}");
            trouble.push("歌");
        }
    }

    if c.runs > 0 {
        println!("\n— 跑步记录 —");
        match ship_runs(things, state_dir, device.clone(), force) {
            Ok(true) => {}
            Ok(false) => waiting_watch = true,
            Err(e) => {
                println!("没弄成：{e:#}");
                trouble.push("跑步记录");
            }
        }    }

    if c.images > 0 {
        println!("\n— 成绩单 —");
        match ship_certs(things, state_dir, force, cli.date, cli.start) {
            Ok(true) => {}
            Ok(false) => waiting_login = true,
            Err(e) => {
                println!("没认出来：{e:#}");
                trouble.push("成绩单");
            }
        }
    }

    if !trouble.is_empty() {
        println!(
            "\n没成的是：{}。上面每一条都写了原因，照着做一次就好。",
            trouble.join("、")
        );
    } else if waiting_watch && waiting_login {
        println!("\n整理好了。就差两步：插上手表再跑一次；想自动写进账号，先 ferry run login。");
    } else if waiting_watch {
        println!("\n整理好了，只差插上手表再跑一次。");
    } else if waiting_login {
        println!("\n成绩单存好了，只差登录一次就能自动写进账号。");
    } else {
        println!("\n都送进去了。");
    }
    Ok(())
}

/// 旧跑步记录：能写进手表就写，手表不在就把整理好的文件留在那儿。
/// 返回 false 表示「还差插上手表这一步」。
fn ship_runs(
    paths: &[PathBuf],
    state_dir: &Path,
    device: Arc<dyn MusicDevice>,
    force: bool,
) -> Result<bool> {
    let out_dir = state_dir.join("runs").join("ready");
    let mut ledger = RunLedger::load(RunLedger::default_path(state_dir));
    if ledger.bad_lines() > 0 {
        eprintln!("提示：运动账本里有 {} 行损坏已忽略", ledger.bad_lines());
    }
    let outcome = activity::import(paths, &out_dir, &mut ledger, "ready", force)?;
    ferry::util::print_import_report(&outcome);
    if outcome.kept.is_empty() && outcome.already.is_empty() {
        anyhow::bail!("这些文件里读不出运动记录（没有时间、距离这样的内容）");
    }

    let info = match probe(device.as_ref()) {
        Ok(i) => i,
        Err(_) => {
            // 上面那段报告已经说了「插手表 / 拖网页」两条路，这里不重复。
            return Ok(false);
        }
    };

    let mut ledger = RunLedger::load(RunLedger::default_path(state_dir));
    let prep = activity::prepare(paths, &ledger, "watch", force)?;
    if prep.kept.is_empty() {
        println!("这些之前已经写进手表了，没有新的。要重来加 --force。");
        return Ok(true);
    }
    let dir = state_dir.join("runs").join("fit");
    let serial = serial_hash(&info.serial);
    let files = activity::write_fit(&prep.kept, &dir, serial)?;
    println!("正在写进手表（{} 次运动）…", files.len());
    let rep = device.push_activities(&files, &mut |cur, all, name| {
        println!("[{cur}/{all}] {name}");
    })?;
    ferry::util::print_activity_push(&rep, files.len());
    let failed: std::collections::HashSet<String> =
        rep.failed.iter().map(|(n, _)| n.clone()).collect();
    for (act, f) in prep.kept.iter().zip(files.iter()) {
        if let Some(n) = f.file_name().and_then(|x| x.to_str()) {
            if !failed.contains(n) {
                ledger.record(act, "watch", n)?;
            }
        }
    }
    println!("拔掉数据线，重启一次手表，在「历史 / 活动」里就能看到。");
    Ok(true)
}

/// 成绩单照片：认出来存好；已经登录过就顺手写进佳明账号。
/// 返回 false 表示「还差登录这一步」。
fn ship_certs(
    paths: &[PathBuf],
    state_dir: &Path,
    force: bool,
    date: Option<chrono::NaiveDate>,
    start: Option<chrono::NaiveTime>,
) -> Result<bool> {
    let images = ferry::route::collect(paths, ferry::route::Kind::Image);
    if images.is_empty() {
        anyhow::bail!("这些路径里没有图片");
    }

    let client = ferry::connect::Client::load(state_dir).ok();
    let mut certs = Vec::new();
    for img in &images {
        print!("认 {} … ", short_name(img));
        match ferry::cert::ocr_image(state_dir, img) {
            Ok(lines) if lines.is_empty() => println!("这张图里没读到字"),
            Ok(lines) => {
                let rows = ferry::cert::group_rows(&lines);
                match ferry::cert::extract(&rows, &short_name(img), date, start) {
                    Ok(one) => {
                        println!("{}", one.summary());
                        certs.push(one);
                    }
                    Err(e) => println!("没认出来（{e:#}）"),
                }
            }
            Err(e) => println!("打不开（{e:#}）"),
        }
    }
    if certs.is_empty() {
        anyhow::bail!("一张都没认出来。图片里要能看清「日期、项目、净成绩」这三样");
    }

    for c in &certs {
        ferry::cert::upsert(state_dir, c)?;
    }
    let all = ferry::cert::load_store(state_dir);
    let path = state_dir.join("runs").join("races-checklist.md");
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(&path, ferry::cert::render_checklist(&all))?;
    println!(
        "记下了 {} 场，清单在 {}",
        all.len(),
        ferry::util::pretty_path(&path)
    );

    let Some(client) = client else {
        println!("想让我直接写进佳明账号，先登录一次：ferry run login");
        return Ok(false);
    };

    for c in &certs {
        if let Some(b) = all.iter().find(|x| x.is_same_race(c)) {
            if b.is_uploaded() && !force {
                println!(
                    "跳过（账号里已经有了，编号 {}）：{}",
                    b.activity_id.as_deref().unwrap_or("-"),
                    c.race
                );
                continue;
            }
        }
        let t = c
            .start_time
            .or_else(|| chrono::NaiveTime::from_hms_opt(8, 0, 0))
            .unwrap();
        let act = ferry::connect::ManualActivity {
            name: c.race.clone(),
            start_local: c.date.and_time(t),
            distance_m: c.distance_m,
            duration_secs: c.duration_secs,
            type_key: "running".to_string(),
            description: format!(
                "由成绩单导入 · {} · 净成绩 {}",
                c.source,
                ferry::activity::manual::format_duration(c.duration_secs)
            ),
        };
        print!("写进佳明账号：{} … ", c.race);
        match client.add_manual_activity(&act) {
            Ok(r) => {
                println!("{}", r.note);
                let id = r.id.map(|v| v.to_string());
                ferry::cert::mark_uploaded(state_dir, c.date, c.distance_m, id.as_deref())?;
            }
            Err(e) => println!("没成（{e:#}），照着清单在网页填一次就行"),
        }
    }
    Ok(true)
}

/// 手表没连上时，先说该做什么，再说技术原因（留给要改代码的人）。
fn ask_for_watch(e: impl std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!(
        "没找到手表。\n\
         把数据线插上，手表屏幕上会问「是否允许访问」，选允许；\n\
         没有弹窗的话，下拉通知栏点一下「文件传输」那一条，再跑一次。\n\
         （技术原因：{e}）"
    )
}

/// 手表序列号 → FIT 里的 32 位设备号。只用来区分「这台表」，不需要可逆。
fn serial_hash(serial: &str) -> u32 {
    let mut h: u32 = 2_166_136_261;
    for b in serial.as_bytes() {
        h ^= u32::from(*b);
        h = h.wrapping_mul(16_777_619);
    }
    h
}

/// 把去重结果压成一句话，放在命令开头，让人先知道要处理多少。
/// 清单里显示文件名就够了，整条绝对路径太长、看着像日志。
fn short_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| p.display().to_string())
}

fn report_prepare(p: &ferry::activity::Prepared) -> String {
    format!(
        "合并重复 {} 次，之前导过 {} 次，跳过文件 {} 个",
        p.merged.len(),
        p.already.len(),
        p.skipped.len()
    )
}
