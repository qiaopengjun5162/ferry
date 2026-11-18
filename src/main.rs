//! 命令行入口。核心逻辑都在 lib 里，这里只负责解析参数、组装、调度。

use anyhow::Result;
use clap::{Parser, Subcommand};
use ferry::device::{probe, LibMtpDevice};
use ferry::ledger::{Ledger, reserve_names};
use ferry::plan::{build_plan, SkipReason};
use ferry::tag;
use ferry::util::{human, print_report};
use ferry::{Config, MusicDevice, SentLog, TargetFolder, scan_songs, tui};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser, Debug)]
#[command(
    name = "ferry",
    about = "Ferry · 渡 —— 把音乐、数据、AI 建议摆渡过河，不经过佳明的云",
    long_about = "按内容去重；手表上任何目录已有的内容默认跳过，不会重复传。\n不带子命令时打开彩色终端界面。",
    version,
    after_help = "示例:\n  ferry                     打开彩色界面\n  ferry scan                只扫描本地音乐\n  ferry plan --folder 播客  预览要传哪些播客\n  ferry send --dir ~/Podcasts --folder podcasts\n  ferry playlist            把当前目录的歌生成一个 .m3u8 歌单\n  ferry verify              把传过的歌读回校验一遍（查坏文件）\n  ferry clean --yes         清空当前目标目录（真的删）"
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
    /// 把当前目录里已有的歌生成一个 .m3u8 歌单（旧清单会被替换掉）
    Playlist,
    /// 主动巡检：把传过的歌从手表读回，重新校验内容是否完好
    Verify,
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
        eprintln!("提示：已传记录里有 {} 行损坏已忽略，可删除 ~/.ferry/sent.txt 重建", sent.bad_lines());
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
        Some(Command::Verify) => {
            let w = probe(device.as_ref()).map_err(|e| anyhow::anyhow!("未连接手表：{e}"))?;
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
            let info = probe(device.as_ref()).map_err(|e| anyhow::anyhow!("未连接手表：{e}"))?;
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

            let mut plan = build_plan(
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
    }
    Ok(())
}
