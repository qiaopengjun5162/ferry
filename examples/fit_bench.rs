//! FIT 解码基准：`just bench-fit`（可选 `N=200000` 加量）。
//!
//! 生成一份指定点数的活动 → 编码成 FIT → 反复解码，取中位和最快耗时。
//! 只量解码：编码在用户那边一场只跑一次，解码在读卡、导入、核对时会反复跑。
//!
//! 为什么把它留在仓库里：上一轮把「每条记录现建一个 HashMap」改成「读定义时
//! 算好偏移」，说的是 3.4 倍——那是口头数字，下次就没人能复现。基准放在这里，
//! 改完自己跑两遍对比，别凭感觉说「快了」。

use chrono::{Duration, TimeZone, Utc};
use ferry::activity::fit::{encode, parse_bytes};
use ferry::activity::{Activity, SourceKind, Sport, TrackPoint};
use std::path::PathBuf;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let n: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(50_000);
    let runs: usize = 15;

    let start = Utc
        .timestamp_opt(1_700_000_000, 0)
        .single()
        .ok_or_else(|| anyhow::anyhow!("起点时间戳算不出来"))?;
    let mut act = Activity::new(
        start,
        Sport::Running,
        SourceKind::Gpx,
        PathBuf::from("bench.gpx"),
    );
    act.summary.duration_secs = Some(n as u32);
    act.summary.distance_m = Some(n as f64 * 2.8);
    act.points = (0..n)
        .map(|i| TrackPoint {
            time: Some(start + Duration::seconds(i as i64)),
            lat: Some(39.9 + i as f64 * 1e-5),
            lon: Some(116.4 + i as f64 * 1e-5),
            altitude: Some(45.0 + (i % 40) as f64 * 0.1),
            distance: Some(i as f64 * 2.8),
            heart_rate: Some(130 + (i % 40) as u8),
            cadence: Some(160 + (i % 20) as u8),
            speed: Some(2.8),
        })
        .collect();

    let bytes = encode(&act, 1);
    // 先跑一次预热，把页错误和分支预测的冷启动摊掉，不然第一次的数字骗人。
    let warm = parse_bytes(&bytes, &PathBuf::from("bench.fit"))?;
    if warm.first().map(|a| a.points.len()) != Some(n) {
        anyhow::bail!("解码回来的点数不对，基准作废");
    }

    let mut times: Vec<f64> = Vec::with_capacity(runs);
    for _ in 0..runs {
        let t = Instant::now();
        let got = parse_bytes(&bytes, &PathBuf::from("bench.fit"))?;
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        if got.first().map(|a| a.points.len()) != Some(n) {
            anyhow::bail!("有一轮解码点数不对，基准作废");
        }
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let median = times[times.len() / 2];
    let best = times[0];
    let mb = bytes.len() as f64 / (1024.0 * 1024.0);
    println!("FIT 解码基准");
    println!("  点数       {n}");
    println!("  文件大小   {mb:.2} MiB");
    println!(
        "  中位耗时   {median:.2} ms  ({:.1} 万点/秒)",
        n as f64 / median / 10.0
    );
    println!(
        "  最快耗时   {best:.2} ms  ({:.1} MiB/s)",
        mb / (best / 1000.0)
    );
    println!("  轮数       {runs}（已预热 1 轮）");
    Ok(())
}
