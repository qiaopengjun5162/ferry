//! 命令行入口。核心逻辑都在 lib 里，这里只负责解析参数、组装、调度。

// 和 lib.rs 同一套硬规矩：生产代码不许 unwrap / expect / panic。
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use ferry::device::open_device_backend;
use ferry::{Config, MusicDevice, SentLog, TargetFolder};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;

mod cmd;

use cmd::ship::{guide, send_things};
use cmd::util::SendOpts;

/// `ferry run` 会用到的几个全局开关。跟 `Cli` 分开传，是为了能先把
/// `cli.command` 移出去再借剩下的字段——直接借整个 `Cli` 会撞上部分移动。
#[derive(Clone, Copy)]
pub(crate) struct RunOptions {
    pub force: bool,
    pub date: Option<chrono::NaiveDate>,
    pub start: Option<chrono::NaiveTime>,
}

#[derive(ValueEnum, Clone, Copy, Debug)]
enum WorkoutFormat {
    /// 编成 FIT workout，送进佳明手表
    Fit,
    /// 渲染成 Intervals.icu 的纯文本课表
    Intervals,
}

#[derive(Parser, Debug)]
#[command(
    name = "ferry",
    about = "Ferry · 把东西送进佳明，把数据算回本地",
    long_about = "Ferry：把东西送进佳明，把数据算回本地。\n\n给它一个文件或一个文件夹，它自己认该送什么：\n  歌 → 送进手表\n  跑步记录 → 送进手表\n  成绩单照片 → 认出来，写进佳明账号\n  训练课表 JSON → 送进手表的训练计划\n算跑后数据用 ferry run brief / metrics，在本地读文件，不联网、不上传。\n课表要离线生成或只校验，用 ferry workout plan.json --out / --dry-run。\n不加东西，它会一步一步问你（只在终端里；管道和脚本里打印用法）。",
    version,
    after_help = "怎么用（就这一种）:\n  ferry 歌.mp3             把歌送进手表\n  ferry ~/下载              看一眼里面是什么，该送的送进去\n  ferry 完赛证书.jpg        认出来，写进佳明账号\n  ferry plan.json          训练课表送进手表\n  ferry run brief run.gpx  跑后数据算成摘要/指标\n  ferry                    不知道从哪下手？敲它，一步一步问你\n\n送进去、算出来都在本机做，不经过佳明的云。\n格式不对、要开会员的，它会当场直说，不让你猜。\n\n更细的开关（一般用不到）: ferry run --help"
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
    /// 把训练计划（JSON）编成 FIT 送进佳明，表上「训练 → 训练计划」里执行
    Workout {
        /// 计划 JSON 文件；不写就从标准输入读（给 AI 脚本用）
        #[arg(value_name = "计划.json")]
        plan: Option<PathBuf>,
        /// 只生成 FIT 文件到这个路径，不送手表
        #[arg(long, value_name = "文件")]
        out: Option<PathBuf>,
        /// 只编译看看，不写文件也不送表
        #[arg(long)]
        dry_run: bool,
        /// 打一份能直接改的计划模板
        #[arg(long)]
        example: bool,
        /// 导出格式：fit 送手表，intervals 贴进 Intervals.icu
        #[arg(long, value_enum, default_value_t = WorkoutFormat::Fit)]
        format: WorkoutFormat,
    },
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
    /// 把本地活动文件压成喂给 AI 的紧凑 JSON（汇总+每公里分段，默认不导GPS）
    Brief {
        /// GPX / TCX / FIT 文件或文件夹
        #[arg(value_name = "路径", required = true)]
        paths: Vec<PathBuf>,
        /// 每隔几个轨迹点采一个（默认不导；1=全导，慎用）
        #[arg(long, value_name = "间隔")]
        samples: Option<usize>,
        /// 最多输出几段每公里分段（默认 20）
        #[arg(long, value_name = "段数")]
        max_splits: Option<usize>,
        /// 写到文件而不是屏幕
        #[arg(long, value_name = "文件")]
        out: Option<PathBuf>,
    },
    /// 把训练负荷算成确定的数（ACWR/CTL/ATL/VDOT），给 AI 当输入
    Metrics {
        /// GPX / TCX / FIT 文件或文件夹
        #[arg(value_name = "路径", required = true)]
        paths: Vec<PathBuf>,
        /// 算到哪天为止（YYYY-MM-DD）；不写就用今天
        #[arg(long, value_name = "日期")]
        as_of: Option<String>,
        /// 写到文件而不是屏幕
        #[arg(long, value_name = "文件")]
        out: Option<PathBuf>,
    },
    /// 生成佳明认得的播放清单（0:/MUSIC/ 绝对路径 + CRLF）
    Playlist {
        /// 歌，或装着歌的文件夹（可多个）
        #[arg(value_name = "路径", required = true)]
        paths: Vec<PathBuf>,
        /// 清单名（会写成 <名字>.m3u8）
        #[arg(long, value_name = "名称", required = true)]
        name: String,
        /// 写到哪儿（默认 ~/.ferry/playlists）
        #[arg(long, value_name = "目录")]
        out: Option<PathBuf>,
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
    /// 看账号里最近的活动：哪几条是 ferry 导的，哪几条不是
    List {
        /// 往回看几天（默认 30）
        #[arg(long, value_name = "天数", default_value_t = 30)]
        days: u32,
    },
}

fn main() {
    // 报错只说人话：不加 "Error:" 前缀，也不打一串技术链条。
    if let Err(e) = real_main() {
        eprintln!("\n{e:#}");
        std::process::exit(1);
    }
}

/// 只有双终端才进向导：管道/脚本里不能卡在等用户输入。
fn should_guide(stdin_terminal: bool, stdout_terminal: bool) -> bool {
    stdin_terminal && stdout_terminal
}

/// 已传记录里读到坏行才提示；0 行不打扰。
fn bad_lines_should_warn(bad: usize) -> bool {
    bad > 0
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();

    let folder = TargetFolder::Music;
    let cfg = Config::discover(Vec::new());
    let state_dir = cfg.home.join(ferry::config::APP_DIR_NAME);
    let device: Arc<dyn MusicDevice> = Arc::from(open_device_backend());
    let sent = SentLog::load(SentLog::default_path(&cfg.home));
    if bad_lines_should_warn(sent.bad_lines()) {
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
            if should_guide(
                std::io::stdin().is_terminal(),
                std::io::stdout().is_terminal(),
            ) {
                return guide(
                    &mut std::io::stdin().lock(),
                    &cfg.home,
                    &state_dir,
                    device,
                    folder,
                );
            }
            // 先给人能照着敲的几条，别一上来就是 Usage/Arguments/Options。
            println!("Ferry · 把东西送进佳明，把数据算回本地。\n");
            println!("  ferry 歌.mp3            把歌送进手表");
            println!("  ferry ~/下载             看一眼里面是什么，该送的送进去");
            println!("  ferry 完赛证书.jpg       认出来，写进佳明账号");
            println!("  ferry plan.json          训练课表送进手表");
            println!("  ferry run brief run.gpx  跑后数据算成摘要/指标");
            println!("  ferry                   不知道从哪下手？敲它，一步一步问你");
            println!(
                "\n送进去、算出来都在本机做，不经过佳明的云。格式不对、要开会员的，它会当场直说。"
            );
            println!("看全部开关：ferry --help");
            return Ok(());
        }
        Some(Command::Workout {
            plan,
            out,
            dry_run,
            example,
            format,
        }) => {
            if example {
                print!("{}", cmd::workout::example_json());
            } else {
                cmd::workout::dispatch(
                    plan,
                    out,
                    dry_run,
                    matches!(format, WorkoutFormat::Intervals),
                    device,
                )?;
            }
        }
        Some(Command::Run(action)) => {
            cmd::run::dispatch(action, &state_dir, &run_opts, &race, device)?
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use cmd::ship::{closing_line, write_checklist};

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

    #[test]
    fn 终端与坏行判断真值表() {
        assert!(should_guide(true, true));
        assert!(!should_guide(true, false));
        assert!(!should_guide(false, true));
        assert!(!should_guide(false, false));

        assert!(!bad_lines_should_warn(0));
        assert!(bad_lines_should_warn(1));
        assert!(bad_lines_should_warn(2));
    }
}
