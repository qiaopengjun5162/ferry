//! GPX 解析（咕咚、Keep、华为运动健康等导出的都是这个）。
//!
//! GPX 标准里只有「时间 + 经纬度 + 海拔」，心率/步频是各家塞在
//! `extensions` 里的私有字段（Garmin 的 gpxtpx、华为的 hw、咕咚的自定义）。
//! 这里按元素名兜底找，不绑定具体命名空间。

use super::model::{Activity, SourceKind, Sport, TrackPoint, guess_utc};
use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, NaiveDateTime, Utc};
use roxmltree::Node;
use std::path::Path;

pub fn parse_path(path: &Path) -> Result<Activity> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("读不了 {}", path.display()))?;
    parse_str(&text, path)
}

pub fn parse_str(text: &str, path: &Path) -> Result<Activity> {
    let doc = roxmltree::Document::parse(text).map_err(|e| anyhow!("GPX 格式有问题: {e}"))?;
    let root = doc.root_element();

    let trk = root
        .descendants()
        .find(|n| n.is_element() && n.tag_name().name() == "trk")
        .ok_or_else(|| anyhow!("这个 GPX 里没有轨迹（trk），可能只是路线文件"))?;

    let sport = trk
        .children()
        .find(|n| n.tag_name().name() == "type")
        .and_then(|n| n.text())
        .map(Sport::parse)
        .unwrap_or(Sport::Running);

    let mut points: Vec<TrackPoint> = Vec::new();
    for pt in trk.descendants().filter(|n| n.tag_name().name() == "trkpt") {
        let lat = pt.attribute("lat").and_then(|v| v.parse::<f64>().ok());
        let lon = pt.attribute("lon").and_then(|v| v.parse::<f64>().ok());
        let mut tp = TrackPoint {
            lat,
            lon,
            ..Default::default()
        };
        for child in pt.children().filter(|n| n.is_element()) {
            match child.tag_name().name() {
                "ele" => tp.altitude = child.text().and_then(|t| t.trim().parse().ok()),
                "time" => tp.time = child.text().and_then(parse_time),
                "speed" => tp.speed = child.text().and_then(|t| t.trim().parse().ok()),
                "hr" => tp.heart_rate = child.text().and_then(parse_hr),
                "cad" => tp.cadence = child.text().and_then(parse_u8),
                "extensions" => fill_extensions(child, &mut tp),
                _ => {}
            }
        }
        if tp.time.is_none() && tp.lat.is_none() {
            continue;
        }
        points.push(tp);
    }

    if points.is_empty() {
        return Err(anyhow!("这个 GPX 里没有可用的轨迹点"));
    }

    let start = points
        .iter()
        .find_map(|p| p.time)
        .or_else(|| {
            // 少数导出把时间只写在 metadata 里
            root.descendants()
                .find(|n| n.tag_name().name() == "time")
                .and_then(|n| n.text())
                .and_then(parse_time)
        })
        .ok_or_else(|| {
            anyhow!("轨迹里没有任何时间戳，佳明没法导入（它靠时间判断这是哪一天的活动）")
        })?;

    // 点按时间排序，防止导出工具乱序
    points.sort_by_key(|p| p.time);

    let mut act = Activity::new(start, sport, SourceKind::Gpx, path.to_path_buf());
    act.points = points;
    Ok(act)
}

/// 在 extensions 的任意层里找 hr / cad / speed，不管前缀叫什么。
fn fill_extensions(node: Node, tp: &mut TrackPoint) {
    for d in node.descendants().filter(|n| n.is_element()) {
        match d.tag_name().name() {
            "hr" if tp.heart_rate.is_none() => tp.heart_rate = d.text().and_then(parse_hr),
            "cad" | "cadence" if tp.cadence.is_none() => tp.cadence = d.text().and_then(parse_u8),
            "speed" if tp.speed.is_none() => {
                tp.speed = d.text().and_then(|t| t.trim().parse().ok())
            }
            "ele" if tp.altitude.is_none() => {
                tp.altitude = d.text().and_then(|t| t.trim().parse().ok())
            }
            _ => {}
        }
    }
}

fn parse_hr(s: &str) -> Option<u8> {
    let v: f64 = s.trim().parse().ok()?;
    if (25.0..=250.0).contains(&v) {
        Some(v.round() as u8)
    } else {
        None
    }
}

fn parse_u8(s: &str) -> Option<u8> {
    let v: f64 = s.trim().parse().ok()?;
    if (0.0..=255.0).contains(&v) {
        Some(v.round() as u8)
    } else {
        None
    }
}

pub fn parse_time(s: &str) -> Option<DateTime<Utc>> {
    let s = s.trim();
    if let Ok(d) = DateTime::parse_from_rfc3339(s) {
        return Some(d.with_timezone(&Utc));
    }
    for fmt in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
    ] {
        if let Ok(n) = NaiveDateTime::parse_from_str(s, fmt) {
            return Some(guess_utc(n));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="Codoon" xmlns="http://www.topografix.com/GPX/1/1"
     xmlns:gpxtpx="http://www.garmin.com/xmlschemas/TrackPointExtension/v1">
  <trk>
    <name>morning run</name>
    <type>running</type>
    <trkseg>
      <trkpt lat="39.9000" lon="116.4000">
        <ele>45.0</ele><time>2026-11-01T01:00:00Z</time>
        <extensions><gpxtpx:TrackPointExtension><gpxtpx:hr>142</gpxtpx:hr><gpxtpx:cad>170</gpxtpx:cad></gpxtpx:TrackPointExtension></extensions>
      </trkpt>
      <trkpt lat="39.9090" lon="116.4000">
        <ele>48.0</ele><time>2026-11-01T01:05:00Z</time>
        <extensions><gpxtpx:TrackPointExtension><gpxtpx:hr>155</gpxtpx:hr><gpxtpx:cad>172</gpxtpx:cad></gpxtpx:TrackPointExtension></extensions>
      </trkpt>
    </trkseg>
  </trk>
</gpx>"#;

    #[test]
    fn reads_points_hr_and_cadence() {
        let a = parse_str(SAMPLE, &PathBuf::from("t.gpx")).unwrap();
        assert_eq!(a.points.len(), 2);
        assert_eq!(a.points[0].heart_rate, Some(142));
        assert_eq!(a.points[0].cadence, Some(170));
        assert_eq!(a.sport, Sport::Running);
        assert_eq!(a.duration_secs(), 300);
        assert!((a.distance_m() - 1000.0).abs() < 30.0);
    }

    #[test]
    fn rejects_track_without_time() {
        let text = r#"<gpx><trk><trkseg><trkpt lat="1" lon="2"/></trkseg></trk></gpx>"#;
        let err = parse_str(text, &PathBuf::from("x.gpx"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("时间"), "错误要讲清原因: {err}");
    }

    #[test]
    fn rejects_route_only_file() {
        let text = r#"<gpx><rte><rtept lat="1" lon="2"/></rte></gpx>"#;
        assert!(parse_str(text, &PathBuf::from("x.gpx")).is_err());
    }
}
