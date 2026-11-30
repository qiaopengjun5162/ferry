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

/// 手表没连上时，先说该做什么，再说技术原因（留给要改代码的人）。
/// 问一个是/否。回车算「不」——随手一回车，不该把输密码这种事办了。
pub(crate) fn ask_yes(question: &str) -> bool {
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
    format!(
        "合并重复 {} 次，之前导过 {} 次，跳过文件 {} 个",
        p.merged.len(),
        p.already.len(),
        p.skipped.len()
    )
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
