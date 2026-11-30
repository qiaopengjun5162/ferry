//! 调 macOS 自带的文字识别，把图片读成一行行带坐标的文字。
//!
//! 识别程序是随二进制带上的几十行 Swift，第一次用现场编译、之后复用缓存。
//! 图片不出本机，也不需要任何 API Key。

use super::Line;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

/// 随二进制一起带上的识别程序源码。
const OCR_SOURCE: &str = include_str!("../../scripts/ocr.swift");
/// 改动识别程序或输出格式时把这个数字加一，旧的缓存会自动作废。
const OCR_VERSION: u32 = 2;

/// 跑一次识别。第一次会编译那个小程序，之后直接用。
pub fn ocr_image(home: &Path, image: &Path) -> Result<Vec<Line>> {
    let bin = ensure_ocr_bin(home)?;
    let out = Command::new(&bin)
        .arg(image)
        .output()
        .with_context(|| format!("调用识别程序失败（{}）", bin.display()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("这张图没读出来：{}", err.trim());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_ocr_output(&text))
}

pub(crate) fn parse_ocr_output(text: &str) -> Vec<Line> {
    text.lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, '\t');
            let y = it.next()?.parse::<f64>().ok()?;
            let x = it.next()?.parse::<f64>().ok()?;
            let text = it.next()?.trim().to_string();
            if text.is_empty() {
                None
            } else {
                Some(Line { y, x, text })
            }
        })
        .collect()
}

/// 把识别程序编译出来并缓存。缓存按版本号命名，升级后旧的自然没用。
pub(crate) fn ensure_ocr_bin(home: &Path) -> Result<PathBuf> {
    let dir = home.join("cache");
    std::fs::create_dir_all(&dir).context("建不了缓存目录 ~/.ferry/cache")?;
    let bin = dir.join(format!("ocr-v{OCR_VERSION}"));

    if bin.exists() {
        return Ok(bin);
    }
    if cfg!(not(target_os = "macos")) {
        bail!("成绩单识别目前只在 macOS 上用（依赖系统自带的文字识别）");
    }

    let src = dir.join("ocr.swift");
    std::fs::write(&src, OCR_SOURCE).context("写识别程序源码失败")?;

    let output = match Command::new("swiftc")
        .args(["-O", "-o"])
        .arg(&bin)
        .arg(&src)
        .output()
    {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!(
            "没装 Swift 命令行工具，识别图片这一步用不了。\
             装一下：命令行执行 xcode-select --install，然后重试；\
             着急的话可以先用 ferry run manual 手动抄。"
        ),
        Err(e) => bail!("编译识别程序失败：{e}"),
    };
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        bail!("编译识别程序失败：{}", err.trim());
    }
    Ok(bin)
}
