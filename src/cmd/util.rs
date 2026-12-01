//! 交互与拼装的小工具：登录、提问、序列号哈希、给压缩后的文件名留个短名字。
//!
//! 这几样被好几条命令共用，放一处，免得「向导一种说法、命令行另一种说法」。

use anyhow::Result;
use std::io::{IsTerminal, Write};
use std::path::Path;

/// 「送东西」这件事的可调项。命令行和向导共用一套，不各写一遍。
#[derive(Clone, Copy)]
pub(crate) struct SendOpts {
    pub(crate) force: bool,
    pub(crate) date: Option<chrono::NaiveDate>,
    pub(crate) start: Option<chrono::NaiveTime>,
}

/// 要上传、但本机还没登录时，当场问一次账号密码。
///
/// 理由很简单：让人为了传两张成绩单，先记住第二条命令、再回来重跑一次，
/// 这三步里任何一步都可能让人放弃。能在原地解决的，就别把人赶走。
///
/// 只在真终端里问——管道、脚本、CI 里问不了，那种情况直接给命令。
pub(crate) fn client_or_login(state_dir: &Path) -> Result<ferry::connect::Client> {
    if ferry::connect::Client::token_path(state_dir).exists() {
        return ferry::connect::Client::load(state_dir);
    }
    if !std::io::stdin().is_terminal() {
        anyhow::bail!("还没登录佳明账号。先跑一次：ferry run login，再回来跑这条");
    }
    println!("第一次用，登录一次就行。登录态只存在本机，以后不用再登。\n");
    ferry::connect::Client::login(state_dir, None, None, None)
}

/// 问一个是/否。回车算「不」——随手一回车，不该把输密码这种事办了。
/// 答案从 `r` 读：调用方传 stdin，测试传一段准备好的输入。
///
/// 读不出来（管道关了、编码坏了）一律算「不」——问的是要不要动账号，
/// 读不清的时候沉默比猜安全。
pub(crate) fn ask_yes<R: std::io::BufRead>(question: &str, r: &mut R) -> bool {
    print!("{question} [y/N] ");
    if std::io::stdout().flush().is_err() {
        return false;
    }
    let mut line = String::new();
    if r.read_line(&mut line).is_err() {
        return false;
    }
    parse_yes(&line)
}

/// 什么样的回答算「是」。
///
/// 只认这几个词：`y` / `yes` / `是`（不分大小写，前后空白不算）。
/// 抽成纯函数是因为 `ask_yes` 读的是 stdin，测试里没法喂；
/// 而这里判错一次的后果是**把用户的密码输进一个他没同意的登录**。
pub(crate) fn parse_yes(line: &str) -> bool {
    matches!(line.trim().to_lowercase().as_str(), "y" | "yes" | "是")
}

/// 手表没连上时，先说清卡在哪一步，再说技术原因。
///
/// 「没找到手表」这一句话下面藏着三种完全不同的处境：线只供电、
/// 表没进传输模式、被桌面程序占着。不分开，用户只会反复插同一根充电线。
pub(crate) fn ask_for_watch(e: impl std::fmt::Display) -> anyhow::Error {
    let head = match ferry::usb::advice(ferry::usb::scan()) {
        Some(a) => a.to_string(),
        None => "把数据线插上，手表屏幕上会问「是否允许访问」，选允许；\n\
                 没有弹窗的话，下拉通知栏点一下「文件传输」那一条，再跑一次。"
            .to_string(),
    };
    anyhow::anyhow!("没找到手表。\n{head}\n（技术原因：{e}）")
}

/// 手表序列号 → FIT 里的 32 位设备号。只用来区分「这台表」，不需要可逆。
pub(crate) fn serial_hash(serial: &str) -> u32 {
    let mut h: u32 = 2_166_136_261;
    for b in serial.as_bytes() {
        h ^= u32::from(*b);
        h = h.wrapping_mul(16_777_619);
    }
    h
}

/// 把去重结果压成一句话，放在命令开头，让人先知道要处理多少。
/// 清单里显示文件名就够了，整条绝对路径太长、看着像日志。
pub(crate) fn short_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| p.display().to_string())
}

pub(crate) fn report_prepare(p: &ferry::activity::Prepared) -> String {
    prepare_summary(p.merged.len(), p.already.len(), p.skipped.len())
}

/// 三个计数拼成一句话。拆出来是因为顺序写错了也照样能编译、照样能跑：
/// 「合并重复 3 次」和「跳过文件 3 个」在屏幕上是同一句话的形状。
pub(crate) fn prepare_summary(merged: usize, already: usize, skipped: usize) -> String {
    format!("合并重复 {merged} 次，之前导过 {already} 次，跳过文件 {skipped} 个")
}

/// 读账号里这段时间的活动，并说清走的是哪条通道。
///
/// 两条通道：有官方只读密钥就走官方的（最稳）；没有就退回登录态——刚写完
/// 活动的人一定有登录态，不该为了看一眼再去配一把钥匙。
///
/// `ferry run check` 和 `ferry run list` 共用这一处：通道选择只写一遍，
/// 否则两个命令迟早对「该用哪条路读」给出不同说法。
pub(crate) fn read_activities(
    state_dir: &Path,
    from: chrono::NaiveDate,
    to: chrono::NaiveDate,
) -> Result<(&'static str, Vec<ferry::personal::Activity>)> {
    if ferry::personal::has_key(state_dir) {
        let mut client = ferry::personal::Client::open(state_dir)?;
        let acts = client.activities(from, to)?;
        Ok(("佳明官方 Personal 接口（只读）", acts))
    } else if ferry::connect::Client::token_path(state_dir).exists() {
        let client = ferry::connect::Client::load(state_dir)?;
        let acts = client.activities(from, to)?;
        Ok(("网页登录态（非官方，和写入同一条通道）", acts))
    } else {
        Err(anyhow::anyhow!(
            "还没有一条能读 Connect 的通道。两条任选其一：\n  \
             · 跑 ferry run login 登录一次（写入和核对都用它）\n  \
             · 或者去 connect.garmin.cn → 设置 → Personal API Key 生成一个，\n    \
             再跑 ferry run key <密钥>（官方只读接口，最稳）"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn 只有明确的几个词算同意() {
        for yes in ["y", "Y", " yes ", "YES", "是", " 是\n"] {
            assert!(parse_yes(yes), "{yes:?} 该算同意");
        }
        // 回车、别的话、半个 y：都不算。这里判宽了就会替用户做主
        for no in ["", "\n", "n", "no", "是的", "yep", "yy", "1", "true"] {
            assert!(!parse_yes(no), "{no:?} 不该算同意");
        }
    }

    #[test]
    fn 序列号哈希是定死的() {
        // FNV-1a 32 位，参考值用 Python 独立算过。
        // 这个值会写进 FIT 文件，变了会让「同一台表」在历史记录里变成两台。
        assert_eq!(serial_hash(""), 2_166_136_261, "空串就是偏移基数本身");
        assert_eq!(serial_hash("0"), 890_022_063);
        assert_eq!(serial_hash("abc"), 440_920_331);
        assert_eq!(serial_hash("4400000001"), 2_233_940_738);
        // 非 ASCII 也要按字节算，不能按字符
        assert_eq!(serial_hash("模拟-1"), 4_207_078_716);
        // 两个不同的序列号不许撞在一起
        assert_ne!(serial_hash("4400000001"), serial_hash("4400000002"));
    }

    #[test]
    fn 清单里只留文件名不留整条路径() {
        assert_eq!(short_name(Path::new("/a/b/跑步.fit")), "跑步.fit");
        assert_eq!(short_name(Path::new("单层.dat")), "单层.dat");
        // 没有文件名的情况（根目录、".."）退回整条路径，不能变成空串
        assert_eq!(short_name(Path::new("/")), "/");
        assert_eq!(short_name(Path::new("..")), "..");
    }

    #[cfg(unix)]
    #[test]
    fn 文件名不是合法utf8时用替换字符而不是丢掉() {
        use std::os::unix::ffi::OsStrExt;
        let p = PathBuf::from(std::ffi::OsStr::from_bytes(b"/a/bad\xff.fit"));
        let name = short_name(&p);
        assert!(name.contains(".fit"), "扩展名要留着：{name}");
        assert!(name.contains('\u{fffd}'), "坏字节换成替换字符：{name}");
    }

    #[test]
    fn 准备阶段的三个计数各归各位() {
        // 三个数字故意都不一样：顺序写错了立刻能看出来
        assert_eq!(
            prepare_summary(2, 1, 3),
            "合并重复 2 次，之前导过 1 次，跳过文件 3 个"
        );
        assert_eq!(
            prepare_summary(0, 0, 0),
            "合并重复 0 次，之前导过 0 次，跳过文件 0 个"
        );

        // 从 Prepared 里取数的那个入口也得走一遍，否则它被换成常量也没人知道
        let act = |n: &str| {
            ferry::activity::Activity::new(
                chrono::DateTime::parse_from_rfc3339("2026-10-18T00:00:00Z")
                    .unwrap()
                    .with_timezone(&chrono::Utc),
                ferry::activity::model::Sport::Running,
                ferry::activity::model::SourceKind::Gpx,
                PathBuf::from(n),
            )
        };
        let p = ferry::activity::Prepared {
            kept: Vec::new(),
            merged: vec![(act("a.gpx"), "和 b.gpx 是同一场".into())],
            already: vec![act("c.gpx")],
            skipped: vec![
                ferry::activity::SkipNote::new("d.gpx", "读不出来"),
                ferry::activity::SkipNote::new("e.gpx", "读不出来"),
            ],
            zips: 1,
        };
        assert_eq!(
            report_prepare(&p),
            "合并重复 1 次，之前导过 1 次，跳过文件 2 个"
        );
    }

    #[test]
    fn 提问从准备好的输入里读答案() {
        let mut yes = std::io::Cursor::new(b"y\n".to_vec());
        assert!(ask_yes("要传吗？", &mut yes));

        let mut no = std::io::Cursor::new(b"\n".to_vec());
        assert!(!ask_yes("要传吗？", &mut no), "回车算不");

        // 读不出内容（管道断了）也必须算「不」，不能默认替用户同意
        struct Broken;
        impl std::io::Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("管道断了"))
            }
        }
        impl std::io::BufRead for Broken {
            fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
                Err(std::io::Error::other("管道断了"))
            }
            fn consume(&mut self, _: usize) {}
        }
        assert!(!ask_yes("要传吗？", &mut Broken));
    }
}
