//! 命令行入口。核心逻辑都在 lib 里，这里只负责解析参数、组装、调度。

use anyhow::Result;
use clap::{Parser, Subcommand};
use garmin_music::device::{probe, LibMtpDevice};
use garmin_music::plan::{build_plan, SkipReason};
use garmin_music::util::{human, print_report};
use garmin_music::{Config, MusicDevice, SentLog, TargetFolder, scan_songs, tui};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser, Debug)]
#[command(
    name = "garmin-music",
    about = "Garmin 音乐管家 —— 把电脑里的音乐传进佳明手表",
    long_about = "按内容去重；手表上任何目录已有的内容默认跳过，不会重复传。\n不带子命令时打开彩色终端界面。",
    version,
    after_help = "示例:\n  garmin-music                     打开彩色界面\n  garmin-music scan                只扫描本地音乐\n  garmin-music plan --folder 播客  预览要传哪些播客\n  garmin-music send --dir ~/Podcasts --folder podcasts\n  garmin-music clean --yes         清空当前目标目录（真的删）"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// 只扫这个目录（可多次指定；不写则扫整个家目录）
    #[arg(long, value_name = "路径", global = true)]
    dir: Vec<PathBuf>,

    /// 目标目录: music | podcasts | audiobooks（默认 music）
    #[arg(long, value_name = "目录", default_value = "music", global = true)]
    folder: String,

    /// 忽略「已传过 / 已在手表」，重传（自动换名避开冲突）
    #[arg(long, global = true)]
    force: bool,

    /// clean 时确认真的删除（不加只看预览）
    #[arg(long, short = 'y', global = true)]
    yes: bool,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// 只扫描本地音乐，列出清单
    Scan,
    /// 读取手表容量与三个目录的内容
    Info,
    /// 预览：这次会传哪些、跳过哪些（不改动手表）
    Plan,
    /// 真正开始传输
    Send,
    /// 预览某个目录里的文件（要删加 --yes）
    Clean,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    let folder = TargetFolder::parse(&cli.folder)
        .ok_or_else(|| anyhow::anyhow!(
            "不认识的目录: {}（可选 music / podcasts / audiobooks）", cli.folder
        ))?;

    let cfg = Config::discover(cli.dir);
    let device: Arc<dyn MusicDevice> = Arc::new(LibMtpDevice);
    let sent = SentLog::load(SentLog::default_path(&cfg.home));
    if sent.bad_lines() > 0 {
        eprintln!("提示：已传记录里有 {} 行损坏已忽略，可删除 ~/.garmin-music/sent.txt 重建", sent.bad_lines());
    }

    let is_send = matches!(cli.command, Some(Command::Send));

    match cli.command {
        None => tui::run(&cfg, device.clone(), sent, folder)?,
        Some(Command::Scan) => {
            let (songs, removed) = scan_songs(&cfg);
            let total: u64 = songs.iter().map(|s| s.size).sum();
            println!("找到 {} 首音乐（内容去重跳过 {} 首，共 {}）：", songs.len(), removed, human(total));
            for s in &songs {
                println!("  {:>8}  {}", s.size_label(), s.name);
            }
        }
        Some(Command::Info) => {
            let w = probe(device.as_ref()).map_err(|e| anyhow::anyhow!("未连接手表：{e}"))?;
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
        Some(Command::Clean) => {
            let info = probe(device.as_ref()).map_err(|e| anyhow::anyhow!("未连接手表：{e}"))?;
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
        Some(Command::Plan) | Some(Command::Send) => {
            let (songs, removed) = scan_songs(&cfg);
            println!("本地 {} 首（内容去重跳过 {removed} 首）", songs.len());

            let info = probe(device.as_ref()).map_err(|e| anyhow::anyhow!("未连接手表：{e}"))?;

            let plan = build_plan(
                folder,
                &songs,
                info.tracks(folder),
                &info.other_tracks(folder),
                &sent,
                cli.force,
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
            if plan.skip_count(SkipReason::SentBefore) > 0 && !cli.force {
                println!("提示: 想重传被记为「已传过」的歌，加 --force");
            }

            if !is_send {
                for item in &plan.send {
                    let rename = if item.remote_name != item.local_name {
                        format!("  ->  {}", item.remote_name)
                    } else {
                        String::new()
                    };
                    println!("  待传 {} ({}){rename}", item.local_name, human(item.size));
                }
                return Ok(());
            }

            if plan.send.is_empty() {
                println!("没有需要传的歌。");
                return Ok(());
            }

            let total = plan.send.len();
            let mut last = 0usize;
            let report = device.upload(&plan.send, folder, &mut |cur, all, name| {
                if cur != last {
                    println!("[{cur}/{all}] {name}");
                    last = cur;
                }
            })?;
            print_report(&report, total);

            // 只把真正落到手表上的记进已传记录，免得下次误判
            if report.verified() > 0 {
                let bad: std::collections::HashSet<&str> = report
                    .failed
                    .iter()
                    .map(|(n, _)| n.as_str())
                    .chain(report.missing.iter().map(|n| n.as_str()))
                    .collect();
                let ok: Vec<[u8; 32]> = plan
                    .send
                    .iter()
                    .filter(|s| !bad.contains(s.remote_name.as_str()))
                    .map(|s| s.fingerprint)
                    .collect();
                let mut sent = sent;
                sent.add_all(ok.into_iter())?;
            }
        }
    }
    Ok(())
}
