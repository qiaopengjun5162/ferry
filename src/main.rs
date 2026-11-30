//! 命令行入口。核心逻辑都在 lib 里，这里只负责解析参数、组装、调度。

// 和 lib.rs 同一套硬规矩：生产代码不许 unwrap / expect / panic。
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use anyhow::Result;
use clap::{Parser, Subcommand};
use ferry::activity::{self, RunLedger};
use ferry::device::{LibMtpDevice, probe};
use ferry::ledger::{Ledger, reserve_names};
use ferry::plan::{SkipReason, build_plan};
use ferry::tag;
use ferry::util::{human, print_report};
use ferry::{Config, MusicDevice, SentLog, TargetFolder, scan_songs};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod cmd;

/// `ferry run` 会用到的几个全局开关。跟 `Cli` 分开传，是为了能先把
/// `cli.command` 移出去再借剩下的字段——直接借整个 `Cli` 会撞上部分移动。
#[derive(Clone, Copy)]
pub(crate) struct RunOptions {
    pub force: bool,
    pub date: Option<chrono::NaiveDate>,
    pub start: Option<chrono::NaiveTime>,
}

/// 「送东西」这件事的可调项。命令行和向导共用一套，不各写一遍。
#[derive(Clone, Copy)]
struct SendOpts {
    force: bool,
    date: Option<chrono::NaiveDate>,
    start: Option<chrono::NaiveTime>,
}

/// 要上传、但本机还没登录时，当场问一次账号密码。
///
/// 理由很简单：让人为了传两张成绩单，先记住第二条命令、再回来重跑一次，
/// 这三步里任何一步都可能让人放弃。能在原地解决的，就别把人赶走。
///
/// 只在真终端里问——管道、脚本、CI 里问不了，那种情况直接给命令。
fn client_or_login(state_dir: &Path) -> Result<ferry::connect::Client> {
    if ferry::connect::Client::token_path(state_dir).exists() {
        return ferry::connect::Client::load(state_dir);
    }
    if !std::io::stdin().is_terminal() {
        anyhow::bail!("还没登录佳明账号。先跑一次：ferry run login，再回来跑这条");
    }
    println!("第一次用，登录一次就行。登录态只存在本机，以后不用再登。\n");
    ferry::connect::Client::login(state_dir, None, None, None)
}

/// 裸跑时的向导：不要求记住任何参数，把东西拖进来就行。
///
/// 只在真终端里进。管道、脚本里进不去——那会让 `ferry | cat` 卡在那儿等输入。
fn guide(
    home: &Path,
    state_dir: &Path,
    device: Arc<dyn MusicDevice>,
    folder: TargetFolder,
) -> Result<()> {
    println!("Ferry · 把电脑上的东西送进佳明。\n");
    println!("把要送的东西拖进这个窗口，再按回车：");
    println!("   歌            → 手表（要插数据线）");
    println!("   跑步记录      → 手表（要插数据线）");
    println!("   成绩单照片    → 佳明账号（不用插表）");
    println!("\n什么都不拖、直接回车，就退出。\n");

    loop {
        print!("> ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        // 读不到东西（Ctrl-D）也当退出，不报错——退出不是失败。
        if std::io::stdin().read_line(&mut line)? == 0 {
            return Ok(());
        }
        let things = ferry::route::parse_dropped(&line);
        if things.is_empty() {
            println!("\n好。以后想用，敲 ferry 就行。");
            return Ok(());
        }

        // 和 `ferry <东西>` 走同一条路：向导只是替你敲了那行命令。
        // 不另造一套，否则两边迟早说法不一致。
        let sent = SentLog::load(SentLog::default_path(home));
        let opts = SendOpts {
            force: false,
            date: None,
            start: None,
        };
        if let Err(e) = send_things(&things, opts, state_dir, device.clone(), sent, folder) {
            println!("\n{e:#}");
        }
        // 送完不吭声会让人以为程序结束了。明说还能继续，也别让人以为必须继续。
        println!("\n还可以接着拖；直接回车退出。\n");
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "ferry",
    about = "Ferry · 把电脑上的东西送进佳明",
    long_about = "Ferry：把电脑上的东西送进佳明。\n\n给它一个文件或一个文件夹，它自己认：\n  歌 → 送进手表\n  跑步记录 → 送进手表\n  成绩单照片 → 认出来，写进佳明账号\n不加东西，它会一步一步问你（只在终端里；管道和脚本里打印用法）。",
    version,
    after_help = "怎么用（就这一种）:\n  ferry 歌.mp3            把歌送进手表\n  ferry ~/下载             看一眼里面是什么，该送的送进去\n  ferry 完赛证书.jpg       认出来，写进佳明账号\n  ferry                   不知道从哪下手？敲它，一步一步问你\n\n它只做一件事：把东西送进佳明。\n装不下、格式不对、要开会员的，它会当场直说，不让你猜。\n\n更细的开关（一般用不到）: ferry run --help"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// 要送进佳明的东西：文件或文件夹，可以给多个
    #[arg(value_name = "东西")]
    things: Vec<PathBuf>,

    /// 重传已经传过的东西（默认跳过）
    #[arg(long, global = true, hide = true)]
    force: bool,

    /// 日期认不出来时补一个（多为日期盖在红章里）（2026-04-19）
    #[arg(long, value_name = "日期", global = true)]
    date: Option<chrono::NaiveDate>,

    /// 成绩单上没印起跑时间时，用它补一个（07:30）
    #[arg(long, value_name = "时刻", global = true)]
    start: Option<chrono::NaiveTime>,

    /// 赛事名认错了时用它覆盖（标题竖排的证书常见）（2026嘉峪关长城马拉松）
    #[arg(long, value_name = "名称", global = true)]
    race: Option<String>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// 账号相关的内部命令（一般用不到）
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
    /// 删掉传错的记录：先列出要删的是哪几条、自动备份详情，加 --yes 才真删
    Rm {
        /// 活动编号（`ferry run check` 里打印的那个）
        #[arg(value_name = "编号", required = true)]
        ids: Vec<i64>,
        /// 确认删除。不加这个只预览，什么都不动
        #[arg(long)]
        yes: bool,
        /// 详情备份到哪儿（默认 ~/.ferry/deleted）
        #[arg(long, value_name = "目录")]
        backup: Option<PathBuf>,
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

    let folder = TargetFolder::Music;
    let cfg = Config::discover(Vec::new());
    let state_dir = cfg.home.join(ferry::config::APP_DIR_NAME);
    let device: Arc<dyn MusicDevice> = Arc::new(LibMtpDevice);
    let sent = SentLog::load(SentLog::default_path(&cfg.home));
    if sent.bad_lines() > 0 {
        eprintln!(
            "提示：已传记录里有 {} 行损坏已忽略，可删除 ~/.ferry/sent.txt 重建",
            sent.bad_lines()
        );
    }

    // 丢东西进来：看它是什么，送它去该去的地方
    if cli.command.is_none() && !cli.things.is_empty() {
        let opts = SendOpts {
            force: cli.force,
            date: cli.date,
            start: cli.start,
        };
        return send_things(&cli.things, opts, &state_dir, device, sent, folder);
    }

    let run_opts = RunOptions {
        force: cli.force,
        date: cli.date,
        start: cli.start,
    };
    let race = cli.race.clone();

    match cli.command {
        None => {
            // 真终端里就直接问，别让人先读懂用法再动手。
            // 管道/脚本里还是打印用法：那里问不了，也不能问。
            if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                return guide(&cfg.home, &state_dir, device, folder);
            }
            // 先给人能照着敲的四条，别一上来就是 Usage/Arguments/Options。
            println!("Ferry · 把电脑上的东西送进佳明。\n");
            println!("  ferry 歌.mp3            把歌送进手表");
            println!("  ferry ~/下载             看一眼里面是什么，该送的送进去");
            println!("  ferry 完赛证书.jpg       认出来，写进佳明账号");
            println!("  ferry                   不知道从哪下手？敲它，一步一步问你");
            println!("\n它只做一件事：把东西送进佳明。格式不对、要开会员的，它会当场直说。");
            println!("看全部开关：ferry --help");
            return Ok(());
        }
        Some(Command::Run(action)) => {
            cmd::run::dispatch(action, &state_dir, &run_opts, &race, device)?
        }
    }
    Ok(())
}

/// 把本地音乐送进手表。
/// 一次「送」的真实结果。
///
/// 不用 `bool`：`false` 的对立面混着两种完全不同的处境——「还差插表 / 登录」
/// 和「送过了但没验上」。混成一个布尔值，最后那句总结就只能说假话。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shipped {
    /// 办完了：确认送进去 `confirmed` 件，另有 `unverified` 件没能读回核对
    Done { confirmed: usize, unverified: usize },
    /// 手表还没连上
    WaitingWatch,
    /// 还没登录佳明账号
    WaitingLogin,
}

impl Shipped {
    fn nothing() -> Self {
        Self::Done {
            confirmed: 0,
            unverified: 0,
        }
    }
}

fn ship_music(
    cfg: &Config,
    device: Arc<dyn MusicDevice>,
    sent: SentLog,
    folder: TargetFolder,
    force: bool,
    dry_run: bool,
    // 「看一眼」数到的音频文件数。用来解释「明明有 mp3、为什么说 0 首」。
    seen_audio: usize,
) -> Result<Shipped> {
    // 这一趟到底确认送进去几件、有几件没验上。总结那句要照着它说，不能凭感觉说「都送进去了」。
    let delivered_confirmed: usize;
    let delivered_unverified: usize;

    {
        let (songs, removed) = scan_songs(cfg);
        if songs.is_empty() {
            // 没歌就别去碰手表：报一句「没找到手表」会让人以为问题在硬件。
            if seen_audio == 1 {
                println!("这个音频文件小于 500KB——像铃声或片段，我没当成完整的歌。");
            } else if seen_audio > 1 {
                println!(
                    "这里 {seen_audio} 个音频文件都小于 500KB——像铃声或片段，我没当成完整的歌。"
                );
            } else {
                println!("这里没有歌。");
            }
            return Ok(Shipped::nothing());
        }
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
                println!(
                    "  待传 {} ({}){rename}{trans}",
                    item.local_name,
                    human(item.size)
                );
            }
            return Ok(Shipped::nothing());
        }

        if plan.send.is_empty() {
            println!("没有需要传的歌。");
            return Ok(Shipped::nothing());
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
        delivered_confirmed = report.hash_verified();
        delivered_unverified = report.unverified.len();
    }
    Ok(Shipped::Done {
        confirmed: delivered_confirmed,
        unverified: delivered_unverified,
    })
}

/// 「丢东西进来」的唯一入口：看清是什么，送它去该去的地方。
///
/// 每一步各自兜错：一件事没成，不该把其余几件也一起停下。
fn send_things(
    things: &[PathBuf],
    opts: SendOpts,
    state_dir: &Path,
    device: Arc<dyn MusicDevice>,
    sent: SentLog,
    folder: TargetFolder,
) -> Result<()> {
    let force = opts.force;

    // 先分清楚「路径打错了」和「文件夹是空的」——这两件事用户要做的事完全不同。
    let gone = ferry::route::missing(things);
    if !gone.is_empty() {
        println!("这些路径找不到：");
        for p in &gone {
            println!("  · {}", p.display());
        }
        if gone.len() == things.len() {
            anyhow::bail!("检查一下是不是打错了（路径、空格、大小写）。");
        }
        println!("其余的先照常处理。");
    }

    let c = ferry::route::survey(things);
    // 空目录不必先说「什么都没有」再补一句「是空的」，一句话说完就够。
    if c.has_work() || c.other > 0 {
        println!("看了一眼：{}。", c.say());
    }
    if !c.has_work() {
        let hint = "我认三种：歌（mp3 / flac / m4a…）、跑步记录（gpx / tcx / fit / zip）、成绩单照片（jpg / png）。";
        if c.other > 0 {
            anyhow::bail!("这里没有能送进佳明的东西。\n{hint}");
        }
        anyhow::bail!("这个文件夹是空的。\n{hint}");
    }

    let mut trouble: Vec<&str> = Vec::new();
    let mut waiting_watch = false;
    let mut waiting_login = false;
    // 真正确认送进去的件数，和「接口说成功、但没能读回核对」的件数。
    // 收尾那一句必须照着这两个数说，不能凭感觉报喜。
    let mut confirmed = 0usize;
    let mut unverified = 0usize;

    if c.music > 0 {
        println!("\n— 歌 —");
        // 只扫给的那几个地方，不顺手把整个家目录翻一遍
        let music_cfg = Config::discover(things.to_vec());
        match ship_music(
            &music_cfg,
            device.clone(),
            sent,
            folder,
            force,
            false,
            c.music,
        ) {
            Ok(Shipped::Done {
                confirmed: ok,
                unverified: bad,
            }) => {
                confirmed += ok;
                unverified += bad;
            }
            Ok(_) => waiting_watch = true,
            Err(e) => {
                println!("没送成：{e:#}");
                trouble.push("歌");
            }
        }
    }

    if c.runs > 0 {
        println!("\n— 跑步记录 —");
        match ship_runs(things, state_dir, device.clone(), force) {
            Ok(Shipped::Done {
                confirmed: ok,
                unverified: bad,
            }) => {
                confirmed += ok;
                unverified += bad;
            }
            Ok(_) => waiting_watch = true,
            Err(e) => {
                println!("没弄成：{e:#}");
                trouble.push("跑步记录");
            }
        }
    }

    if c.images > 0 {
        println!("\n— 成绩单 —");
        match ship_certs(things, state_dir, force, opts.date, opts.start) {
            Ok(Shipped::Done {
                confirmed: ok,
                unverified: bad,
            }) => {
                confirmed += ok;
                unverified += bad;
            }
            Ok(_) => waiting_login = true,
            Err(e) => {
                println!("没认出来：{e:#}");
                trouble.push("成绩单");
            }
        }
    }

    println!(
        "\n{}",
        closing_line(
            &trouble,
            waiting_watch,
            waiting_login,
            confirmed,
            unverified
        )
    );
    Ok(())
}

/// 把填表清单写到 ~/.ferry/runs/races-checklist.md，返回它的路径。
///
/// 抽出来是因为有两处要写：识别完一批之后，以及「只上传不给图」时刷新一次。
fn write_checklist(state_dir: &Path, certs: &[ferry::cert::Certificate]) -> Result<PathBuf> {
    let path = state_dir.join("runs").join("races-checklist.md");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, ferry::cert::render_checklist(certs))?;
    Ok(path)
}

/// 收尾那一句。
///
/// 这是用户唯一会记住的一句话，必须照着事实说。之前这里是写死的
/// 「都送进去了」——哪怕一件都没验上、表里根本没有，屏幕上也照样报喜。
/// 报喜比报错更坏：报错人会再试一次，报喜人就以为办完了。
fn closing_line(
    trouble: &[&str],
    waiting_watch: bool,
    waiting_login: bool,
    confirmed: usize,
    unverified: usize,
) -> String {
    if !trouble.is_empty() {
        return format!(
            "没成的是：{}。上面每一条都写了原因，照着做一次就好。",
            trouble.join("、")
        );
    }
    if waiting_watch && waiting_login {
        return "整理好了。就差两步：插上手表再跑一次；想自动写进账号，先 ferry run login。"
            .to_string();
    }
    if waiting_watch {
        return "整理好了，只差插上手表再跑一次。".to_string();
    }
    if waiting_login {
        // 上面已经把「手机上怎么填」讲全了，这里只确认结果，不再推销登录这一步。
        return "成绩单存好了。".to_string();
    }
    match (confirmed, unverified) {
        (0, 0) => "没有要送的：东西早就在表上了。".to_string(),
        (0, n) => format!("{n} 件都没能确认写进去。拔线重插再看一眼，表里没有就是没传成。"),
        (c, 0) => format!("{c} 件都送进去了，读回核对过。"),
        (c, n) => format!(
            "{c} 件确认送进去了；还有 {n} 件接口说成功、但没能读回核对 ——              拔线重插后看一眼表里到底有没有。"
        ),
    }
}

/// 旧跑步记录：能写进手表就写，手表不在就把整理好的文件留在那儿。
/// 返回 false 表示「还差插上手表这一步」。
fn ship_runs(
    paths: &[PathBuf],
    state_dir: &Path,
    device: Arc<dyn MusicDevice>,
    force: bool,
) -> Result<Shipped> {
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
            return Ok(Shipped::WaitingWatch);
        }
    };

    let mut ledger = RunLedger::load(RunLedger::default_path(state_dir));
    let prep = activity::prepare(paths, &ledger, "watch", force)?;
    if prep.kept.is_empty() {
        println!("这些之前已经写进手表了，没有新的。要重来加 --force。");
        return Ok(Shipped::nothing());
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
    // 运动记录没有读回哈希那道关，接口说写进去就算写进去了；
    // 失败的那几个已经在上面的报告里逐个点名，这里只报数。
    Ok(Shipped::Done {
        confirmed: rep.ok,
        unverified: 0,
    })
}

/// 成绩单照片：认出来存好；已经登录过就顺手写进佳明账号。
/// 返回 false 表示「还差登录这一步」。
fn ship_certs(
    paths: &[PathBuf],
    state_dir: &Path,
    force: bool,
    date: Option<chrono::NaiveDate>,
    start: Option<chrono::NaiveTime>,
) -> Result<Shipped> {
    let images = ferry::route::collect(paths, ferry::route::Kind::Image);
    if images.is_empty() {
        anyhow::bail!("这些路径里没有图片");
    }

    let mut client = ferry::connect::Client::load(state_dir).ok();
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
                    Err(e) => {
                        let msg = format!("{e:#}");
                        println!("没认出来（{msg}）");
                        // 缺日期是唯一「补一个参数就能成」的情况，给一条能直接复制的命令。
                        if msg.contains("没认出比赛日期") && date.is_none() {
                            println!("  补个日期再跑一次（把 2026-10-25 换成比赛那天）：");
                            println!("    ferry \"{}\" --date 2026-10-25", img.display());
                        }
                    }
                }
            }
            Err(e) => println!("打不开（{e:#}）"),
        }
    }
    if certs.is_empty() {
        // 每张图的原因都已经逐条打在上面了，这里不再补一句泛泛的、跟上面打架的话。
        anyhow::bail!("没有一张认出来。");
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

    // 认出来了但还没登录：在真终端里就问一句，别把「再跑一条命令」丢给用户。
    // 大多数人放弃的就是这一步。都已经在账号里了就不问，不拿登录烦人。
    if client.is_none() && std::io::stdin().is_terminal() {
        let pending = ferry::cert::render_fill_guide(&all);
        if !pending.is_empty() && ask_yes("要现在写进佳明账号吗？（输一次密码，只存在这台电脑）")
        {
            client = Some(ferry::connect::Client::login(state_dir, None, None, None)?);
        }
    }

    let Some(client) = client else {
        let guide = ferry::cert::render_fill_guide(&all);
        if guide.is_empty() {
            println!("这几场都已经在账号里了。");
        } else {
            print!("{guide}");
        }
        if !std::io::stdin().is_terminal() {
            println!("\n（想让它自己写进账号，先登录一次：ferry run login）");
        }
        return Ok(Shipped::WaitingLogin);
    };

    let mut uploaded = 0usize;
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
        let t = c.start_time.unwrap_or_else(ferry::util::default_start_time);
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
                uploaded += 1;
            }
            Err(e) => println!("没成（{e:#}），照着清单在网页填一次就行"),
        }
    }
    Ok(Shipped::Done {
        confirmed: uploaded,
        unverified: 0,
    })
}

/// 手表没连上时，先说该做什么，再说技术原因（留给要改代码的人）。
/// 问一个是/否。回车算「不」——随手一回车，不该把输密码这种事办了。
fn ask_yes(question: &str) -> bool {
    print!("{question} [y/N] ");
    if std::io::stdout().flush().is_err() {
        return false;
    }
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_lowercase().as_str(), "y" | "yes" | "是")
}

/// 手表没连上时，先说清卡在哪一步，再说技术原因。
///
/// 「没找到手表」这一句话下面藏着三种完全不同的处境：线只供电、
/// 表没进传输模式、被桌面程序占着。不分开，用户只会反复插同一根充电线。
fn ask_for_watch(e: impl std::fmt::Display) -> anyhow::Error {
    let head = match ferry::usb::advice(ferry::usb::scan()) {
        Some(a) => a.to_string(),
        None => "把数据线插上，手表屏幕上会问「是否允许访问」，选允许；\n\
                 没有弹窗的话，下拉通知栏点一下「文件传输」那一条，再跑一次。"
            .to_string(),
    };
    anyhow::anyhow!("没找到手表。\n{head}\n（技术原因：{e}）")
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：一件都没验上时，屏幕上不能出现「都送进去了」。
    ///
    /// 实测过：假 MP3 写进 Forerunner 265，MTP 说成功、目录里也查得到名字，
    /// 读回却是 0 字节；拔线重插再看，文件根本不在，而旧代码照样报喜。
    #[test]
    fn 没验上的时候不许说都送进去了() {
        let line = closing_line(&[], false, false, 0, 1);
        assert!(!line.contains("都送进去了"), "一件都没验上还报喜：{line}");
        assert!(
            line.contains("没能确认"),
            "要说清是没确认，不是成功：{line}"
        );
    }

    #[test]
    fn 全部验上才说都送进去了() {
        let line = closing_line(&[], false, false, 3, 0);
        assert!(line.contains("3 件都送进去了"), "{line}");
    }

    #[test]
    fn 有确认也有没验上时两个数都要说() {
        let line = closing_line(&[], false, false, 2, 1);
        assert!(
            line.contains('2') && line.contains('1'),
            "两个数都得露出来，不能只报好的那个：{line}"
        );
        assert!(line.contains("没能读回核对"), "{line}");
    }

    #[test]
    fn 什么都没送时不能说送进去了() {
        let line = closing_line(&[], false, false, 0, 0);
        assert!(
            line.contains("没有要送的"),
            "全是早就有的，就该说没有要送：{line}"
        );
        assert!(!line.contains("送进去了"), "一件没送还说送进去了：{line}");
    }

    #[test]
    fn 有失败时先说失败() {
        // 有 trouble 时别的分支都得让路，不然两句话互相打脸
        let line = closing_line(&["歌"], false, false, 3, 0);
        assert!(line.contains("没成的是：歌"), "{line}");
    }

    fn 一张成绩单() -> ferry::cert::Certificate {
        ferry::cert::Certificate {
            race: "某马拉松".into(),
            date: chrono::NaiveDate::from_ymd_opt(2026, 9, 26).unwrap(),
            start_time: None,
            distance_m: 42195.0,
            duration_secs: 12_602,
            bib: Some("A1234".into()),
            name: Some("张三".into()),
            source: "测试".into(),
            uploaded_at: None,
            activity_id: None,
        }
    }

    #[test]
    fn 清单目录不存在时会自己建出来() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_checklist(dir.path(), &[一张成绩单()]).unwrap();

        assert!(path.exists(), "{} 该被建出来", path.display());
        assert!(
            path.ends_with("runs/races-checklist.md"),
            "路径变了，文档里写的地址就对不上了：{}",
            path.display()
        );
    }

    /// 清单文件出过事：`run cert --upload` 没登录就提前退出，清单一直停在
    /// 旧文案（还写着「手机 App 里能加」），用户照着找入口却找不到。
    /// 修法是「先刷清单再要登录」，所以「重跑会不会整份覆盖」值得钉住。
    #[test]
    fn 清单重跑会覆盖掉旧内容() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        std::fs::create_dir_all(state.join("runs")).unwrap();
        std::fs::write(
            state.join("runs/races-checklist.md"),
            "旧文案：在手机 App 的活动页右下角点 +",
        )
        .unwrap();

        let path = write_checklist(state, &[一张成绩单()]).unwrap();
        let text = std::fs::read_to_string(path).unwrap();

        assert!(
            !text.contains("旧文案"),
            "重跑要整份覆盖，不能新旧混着：{text}"
        );
        assert!(text.contains("某马拉松"), "新的那场得写进去：{text}");
        assert!(text.contains("A1234"), "对账用的参赛号也要在：{text}");
    }
}
