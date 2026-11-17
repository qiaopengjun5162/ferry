//! 命令行入口。核心逻辑都在 lib 里，这里只负责解析参数、组装、调度。

use anyhow::Result;
use garmin_music::device::{probe, LibMtpDevice};
use garmin_music::plan::{build_plan, SkipReason};
use garmin_music::util::human;
use garmin_music::{scan_songs, tui, Config, MusicDevice, SentLog, TargetFolder};
use std::path::PathBuf;
use std::sync::Arc;

fn usage() {
    println!("Garmin 音乐管家 —— 把电脑里的音乐传进佳明手表");
    println!();
    println!("用法:");
    println!("  garmin-music                      打开彩色界面（默认）");
    println!("  garmin-music scan                 只扫描本地音乐，列出清单");
    println!("  garmin-music info                 读取手表容量与三个目录的内容");
    println!("  garmin-music plan                 预览：这次会传哪些、跳过哪些");
    println!("  garmin-music send                 真正开始传输");
    println!("  garmin-music clean                预览某个目录里的文件（要删加 --yes）");
    println!();
    println!("选项:");
    println!("  --dir <路径>      只扫这个目录（可多次指定；不写则扫整个家目录）");
    println!("  --folder <目录>   目标目录: music | podcasts | audiobooks（默认 music）");
    println!("  --force           忽略「已传过 / 已在手表」，重传（自动换名避开冲突）");
    println!("  --yes             clean 时确认真的删除（不加只看预览）");
    println!("  -h, --help        显示本帮助");
    println!();
    println!("说明: 按内容去重；手表上任何目录已有的内容默认跳过，不会重复传。");
}

struct Args {
    command: Option<String>,
    dirs: Vec<PathBuf>,
    folder: TargetFolder,
    force: bool,
    yes: bool,
}

fn parse_args(raw: Vec<String>) -> std::result::Result<Args, String> {
    let mut args = Args {
        command: None,
        dirs: Vec::new(),
        folder: TargetFolder::Music,
        force: false,
        yes: false,
    };
    let mut i = 0;
    while i < raw.len() {
        match raw[i].as_str() {
            "--dir" => {
                let v = raw.get(i + 1).ok_or("--dir 后面要跟一个路径")?;
                args.dirs.push(PathBuf::from(v));
                i += 2;
            }
            "--folder" => {
                let v = raw.get(i + 1).ok_or("--folder 后面要跟 music/podcasts/audiobooks")?;
                args.folder = TargetFolder::parse(v)
                    .ok_or_else(|| format!("不认识的目录: {v}（可选 music / podcasts / audiobooks）"))?;
                i += 2;
            }
            "--force" => {
                args.force = true;
                i += 1;
            }
            "--yes" | "-y" => {
                args.yes = true;
                i += 1;
            }
            s if s.starts_with('-') => return Err(format!("不认识的选项: {s}")),
            s => {
                if args.command.is_some() {
                    return Err(format!("多余的参数: {s}"));
                }
                args.command = Some(s.to_string());
                i += 1;
            }
        }
    }
    Ok(args)
}

fn main() -> Result<()> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|a| a == "--help" || a == "-h") {
        usage();
        return Ok(());
    }
    let args = match parse_args(raw) {
        Ok(a) => a,
        Err(e) => {
            println!("参数有误：{e}\n");
            usage();
            return Ok(());
        }
    };

    let cfg = Config::discover(args.dirs);
    let device: Arc<dyn MusicDevice> = Arc::new(LibMtpDevice);
    let sent = SentLog::load(SentLog::default_path(&cfg.home));

    match args.command.as_deref() {
        Some("scan") => {
            let (songs, removed) = scan_songs(&cfg);
            let total: u64 = songs.iter().map(|s| s.size).sum();
            println!("找到 {} 首音乐（内容去重跳过 {} 首，共 {}）：", songs.len(), removed, human(total));
            for s in &songs {
                println!("  {:>8}  {}", s.size_label(), s.name);
            }
        }
        Some("info") => match probe(device.as_ref()) {
            Ok(w) => {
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
            Err(e) => println!("未连接手表：{e}"),
        },
        Some("clean") => {
            let info = match probe(device.as_ref()) {
                Ok(w) => w,
                Err(e) => {
                    println!("未连接手表：{e}");
                    return Ok(());
                }
            };
            let tracks = info.tracks(args.folder);
            if tracks.is_empty() {
                println!("{} 目录是空的，没什么可删。", args.folder.dir_name());
                return Ok(());
            }
            let bytes: u64 = tracks.iter().map(|t| t.size).sum();
            println!(
                "{}（{}）里有 {} 个文件 / {}：",
                args.folder.dir_name(),
                args.folder.label(),
                tracks.len(),
                human(bytes)
            );
            for t in tracks.iter().take(20) {
                println!("  {:>9}  {}", human(t.size), t.name);
            }
            if tracks.len() > 20 {
                println!("  …… 还有 {} 个", tracks.len() - 20);
            }
            if !args.yes {
                println!("\n这是预览，**什么都没删**。确认要清空这个目录，就在命令后加 --yes");
                return Ok(());
            }
            let names: Vec<String> = tracks.iter().map(|t| t.name.clone()).collect();
            match device.remove(args.folder, &names) {
                Ok(n) => println!("\n已删除 {n} 个文件，释放 {}", human(bytes)),
                Err(e) => println!("删除失败：{e}"),
            }
        }
        Some("plan") | Some("send") => {
            let is_send = args.command.as_deref() == Some("send");
            let (songs, removed) = scan_songs(&cfg);
            println!("本地 {} 首（内容去重跳过 {removed} 首）", songs.len());

            let info = match probe(device.as_ref()) {
                Ok(w) => w,
                Err(e) => {
                    println!("未连接手表：{e}");
                    return Ok(());
                }
            };

            let plan = build_plan(
                args.folder,
                &songs,
                info.tracks(args.folder),
                &info.other_tracks(args.folder),
                &sent,
                args.force,
            );
            println!(
                "目标目录: {}（{}）  已跳过 {} 首，待传 {} 首 / {}",
                args.folder.dir_name(),
                args.folder.label(),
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
            if plan.skip_count(SkipReason::SentBefore) > 0 && !args.force {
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
            let report = device.upload(&plan.send, args.folder, &mut |cur, all, name| {
                if cur != last {
                    println!("[{cur}/{all}] {name}");
                    last = cur;
                }
            })?;
            println!(
                "完成：确认写入 {} 首，失败 {} 首，未出现在手表上 {} 首（共 {total} 首）",
                report.verified(),
                report.fail,
                report.missing.len()
            );
            for (name, err) in &report.failed {
                println!("  失败  {name} —— {err}");
            }
            for name in &report.missing {
                println!("  未出现 {name}（手表静默丢弃，下次运行会自动换个名字重传）");
            }
            for note in &report.notes {
                println!("  提示  {note}");
            }

            // 只把真正落到手表上的记进已传记录，免得下次误判
            if report.verified() > 0 {
                let bad: std::collections::HashSet<&str> = report
                    .failed
                    .iter()
                    .map(|(n, _)| n.as_str())
                    .chain(report.missing.iter().map(|n| n.as_str()))
                    .collect();
                let ok: Vec<u64> = plan
                    .send
                    .iter()
                    .filter(|s| !bad.contains(s.remote_name.as_str()))
                    .map(|s| s.fingerprint)
                    .collect();
                let mut sent = sent;
                sent.add_all(ok.into_iter())?;
            }
        }
        Some(other) => {
            println!("未知命令: {other}\n");
            usage();
        }
        None => tui::run(&cfg, device.clone(), sent, args.folder)?,
    }
    Ok(())
}
