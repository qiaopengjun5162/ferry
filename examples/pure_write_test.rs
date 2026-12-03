//! 在真表上验证纯 Rust 后端的写入闭环：传一首 → 读回校验 → 删掉。
//!
//! 只验 `FERRY_MTP_BACKEND=pure` 那条路（mtp_rs），因为 libmtp 那条已经在
//! 11-29/11-30 验过多次。净效果为零：传进去的测试文件最后一定删掉。
//!
//! ```text
//! cargo run --example pure_write_test -- /tmp/ferry-pure-test-20261130.mp3
//! ```
//!
//! 手表要插着、处于 MTP 模式（PID 50a1，不是充电态的 0003），屏幕上点过允许。

use ferry::device::{hash_local_file, open_device_backend};
use ferry::folder::TargetFolder;
use ferry::model::RemoteSong;
use std::path::PathBuf;

fn main() {
    let path = match std::env::args().nth(1) {
        Some(p) => PathBuf::from(p),
        None => {
            eprintln!("用法：cargo run --example pure_write_test -- <测试音频路径>");
            std::process::exit(2);
        }
    };

    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .expect("测试文件要有文件名")
        .to_string();

    let fingerprint = hash_local_file(&path).expect("测试文件要能算出哈希");
    let size = std::fs::metadata(&path)
        .expect("测试文件要能读到大小")
        .len();
    let song = RemoteSong {
        path: path.clone(),
        local_name: name.clone(),
        remote_name: name.clone(),
        size,
        ext: "mp3".into(),
        fingerprint,
    };

    // 用默认的后端——就是用户直接敲 ferry 时走的那条路。
    let device = open_device_backend();

    // 传之前先看一眼：万一上次没删干净，这次别把自己绕进去。
    let before = device.info().expect("传之前要能读到手表");
    let already = before
        .folders
        .iter()
        .find(|f| f.folder == TargetFolder::Music)
        .is_some_and(|f| f.tracks.iter().any(|t| t.name.eq_ignore_ascii_case(&name)));
    if already {
        eprintln!("手表上已经有 {name}，先删干净再跑，避免误判");
        std::process::exit(2);
    }

    println!("=== 1. 用 pure 后端传进去 ===");
    let report = device
        .upload(&[song], TargetFolder::Music, &mut |i, n, f| {
            println!("  [{i}/{n}] {f}");
        })
        .expect("pure 后端上传不该崩");
    println!(
        "  接口成功 {} · 失败 {} · 目录里没有 {} · 读回不符 {} · 读回校验通过 {}",
        report.ok,
        report.fail,
        report.missing.len(),
        report.mismatch.len(),
        report.verified.len()
    );
    for (n, e) in &report.failed {
        println!("    失败：{n} — {e}");
    }
    for n in &report.missing {
        println!("    目录里没有：{n}");
    }
    for (n, e) in &report.mismatch {
        println!("    读回不符：{n} — {e}");
    }
    for (n, e) in &report.unverified {
        println!("    没读出来：{n} — {e}");
    }

    // 只有逐字节校验通过才算真的写进去了——和项目其他地方的口径一致。
    let wrote = report
        .verified
        .iter()
        .any(|v| v.name.eq_ignore_ascii_case(&name));
    if !wrote {
        eprintln!("没验上：pure 后端没把文件逐字节读回校验通过，不算成功");
        // 即便没验上，也尝试删一次——可能文件其实在，只是读回失败。
        let _ = device.remove(TargetFolder::Music, std::slice::from_ref(&name));
        std::process::exit(1);
    }

    println!("=== 2. 再读一次目录，确认文件真在 ===");
    let after = device.info().expect("传完要能读到手表");
    let present = after
        .folders
        .iter()
        .find(|f| f.folder == TargetFolder::Music)
        .is_some_and(|f| f.tracks.iter().any(|t| t.name.eq_ignore_ascii_case(&name)));
    println!(
        "  {name} 在 Music 目录里：{}",
        if present { "是" } else { "否" }
    );

    println!("=== 3. 用 pure 后端删掉 ===");
    let removed = device
        .remove(TargetFolder::Music, std::slice::from_ref(&name))
        .expect("pure 后端删除不该崩");
    println!("  删掉 {removed} 个");

    let final_state = device.info().expect("删完要能读到手表");
    let still = final_state
        .folders
        .iter()
        .find(|f| f.folder == TargetFolder::Music)
        .is_some_and(|f| f.tracks.iter().any(|t| t.name.eq_ignore_ascii_case(&name)));
    if still {
        eprintln!("删完还在——测试文件没清干净，请手动处理 {name}");
        std::process::exit(1);
    }
    println!("  删完确认不在了：是");

    if present && removed == 1 && !still {
        println!("\npure 后端写入闭环验证通过：传进去、读回校验一致、删干净。");
    } else {
        eprintln!("\n写入闭环不完整，别切默认。");
        std::process::exit(1);
    }
}
