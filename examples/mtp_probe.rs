//! 换底层库的验证工具：让两条路各读一遍同一块表，看结果一不一样。
//!
//! 换 `mtp-rs` 的风险不在编译，在「它读出别的东西」——目录少了、容量不对、
//! 序列号变了。这个脚本把两边并排打出来，一眼就能看出差异。
//!
//! **只读，不写、不删、不建目录。** 跑法：
//!
//! ```text
//! cargo run --example mtp_probe            # 两边都读，对比
//! cargo run --example mtp_probe -- pure    # 只读纯 Rust 那条
//! cargo run --example mtp_probe -- libmtp  # 只读现在那条
//! ```
//!
//! 手表要插着、解锁、在屏幕上点了「允许」，并且关掉佳明 Express / 访达窗口
//! ——它们会独占设备，两边都会打不开。

use ferry::device::{LibMtpDevice, MusicDevice, PureDevice};
use ferry::model::DeviceInfo;

fn main() {
    let which = std::env::args().nth(1).unwrap_or_else(|| "both".into());
    let (run_libmtp, run_pure) = match which.as_str() {
        "pure" => (false, true),
        "libmtp" => (true, false),
        _ => (true, true),
    };

    // 两边都读的时候先读老路再读新路：万一某个库关不干净、把设备占住了，
    // 后面那个失败的原因就说不清。老路在前，出问题一眼能归因。
    let old = if run_libmtp {
        Some(("libmtp（现在默认）", LibMtpDevice.info()))
    } else {
        None
    };
    let new = if run_pure {
        Some(("mtp-rs（纯 Rust）", PureDevice.info()))
    } else {
        None
    };

    for (label, r) in [old.as_ref(), new.as_ref()].into_iter().flatten() {
        println!("=== {label} ===");
        match r {
            Ok(info) => print_info(info),
            Err(e) => println!("  读不到：{e}"),
        }
        println!();
    }

    // 两边都成功才谈得上「一样不一样」。一边失败时说结论就是瞎猜。
    if let (Some((_, Ok(a))), Some((_, Ok(b)))) = (old.as_ref(), new.as_ref()) {
        compare(a, b);
    }
}

fn print_info(info: &DeviceInfo) {
    println!("  名字：{}", info.name);
    println!("  序列号：{}", info.serial);
    println!(
        "  容量：{} / 剩 {}",
        bytefmt::format(info.total.max(1)),
        bytefmt::format(info.free.max(1))
    );
    for f in &info.folders {
        println!("  {}：{} 个文件", f.folder.dir_name(), f.tracks.len());
    }
}

fn compare(a: &DeviceInfo, b: &DeviceInfo) {
    println!("=== 对比 ===");
    let mut same = true;

    if a.serial == b.serial {
        println!("  一致  序列号：{}", a.serial);
    } else {
        println!(
            "  **不同** 序列号：libmtp 说 {}，mtp-rs 说 {}",
            a.serial, b.serial
        );
        same = false;
    }

    // 剩余空间每次读都可能在变（后台在写日志），只比总容量。
    if a.total == b.total {
        println!("  一致  总容量：{}", a.total);
    } else {
        println!(
            "  **不同** 总容量：libmtp 说 {}，mtp-rs 说 {}",
            a.total, b.total
        );
        same = false;
    }

    for folder in ferry::folder::TargetFolder::ALL {
        let count = |i: &DeviceInfo| {
            i.folders
                .iter()
                .find(|f| f.folder == folder)
                .map(|f| f.tracks.len())
                .unwrap_or(0)
        };
        let (l, r) = (count(a), count(b));
        if l == r {
            println!("  一致  {} 文件数：{l}", folder.dir_name());
        } else {
            println!(
                "  **不同** {} 文件数：libmtp 说 {l}，mtp-rs 说 {r}",
                folder.dir_name()
            );
            same = false;
        }
    }

    if same {
        println!("\n两边读出来完全一样：可以接着验写入（传一首歌，读完再删）。");
    } else {
        println!("\n有差异。先别切默认后端——先看差在哪个目录/字段。");
    }
}
