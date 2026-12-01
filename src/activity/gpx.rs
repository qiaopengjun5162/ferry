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

    // 一个文件可能有多条 trk：导出工具按「暂停」切段，或者热身/正赛分开记。
    // 以前只读第一条，后面的点**静默丢掉**——半场活动变四分之一场，
    // 用户还以为导成功了。全读进来、按时间排好，就是一次活动。
    let tracks: Vec<Node> = root
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "trk")
        .collect();
    if tracks.is_empty() {
        return Err(anyhow!("这个 GPX 里没有轨迹（trk），可能只是路线文件"));
    }

    let sport = tracks
        .iter()
        .find_map(|trk| {
            trk.children()
                .find(|n| n.tag_name().name() == "type")
                .and_then(|n| n.text())
                .map(Sport::parse)
        })
        .unwrap_or(Sport::Running);

    let mut points: Vec<TrackPoint> = Vec::new();
    for trk in &tracks {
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
    }

    if points.is_empty() {
        return Err(anyhow!("这个 GPX 里没有可用的轨迹点"));
    }

    // 先排序再取开始时间：导出工具乱序时，文档里第一个点不一定是**最早**的那个，
    // 先取 first 再排会让整场活动平移（和 TCX 那边同一个坑）。
    points.sort_by_key(|p| p.time);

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

    let mut act = Activity::new(start, sport, SourceKind::Gpx, path.to_path_buf());
    act.points = points;
    Ok(act)
}

/// 在 extensions 的任意层里找 hr / cad / speed / ele，不管前缀叫什么。
fn fill_extensions(node: Node, tp: &mut TrackPoint) {
    for d in node.descendants().filter(|n| n.is_element()) {
        // 扩展里的元素名是各家自己定的，大小写并不统一：Garmin 的 gpxtpx 是
        // 小写 speed，有些 App 照抄 TCX 的写法给成 Speed。只在这块放宽，
        // 核心元素（ele/time/trkpt）仍按 GPX schema 严格匹配——那些写错了
        // 说明文件本身有问题，不该猜。
        let name = d.tag_name().name().to_ascii_lowercase();
        match name.as_str() {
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

    // ---------------------------------------------------------- 字段与边界
    //
    // 上面三条只保证「一条最简单的轨迹能读」。变异测试在这块漏了一批：
    // 普通子元素（非 extensions）的 ele/speed/hr/cad 没人断言、取值范围
    // 的两端没测、多条 trk 只读第一条、开始时间的取法。

    fn gpx_of(body: &str) -> String {
        format!(r#"<?xml version="1.0" encoding="UTF-8"?><gpx version="1.1">{body}</gpx>"#)
    }

    fn parse_one(xml: &str) -> Activity {
        parse_str(xml, &PathBuf::from("t.gpx")).unwrap()
    }

    #[test]
    fn 从文件读入和从字符串解析一致() {
        // parse_str 整个换成 `Ok(空活动)` 时只有这条会红。
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.gpx");
        std::fs::write(&p, SAMPLE).unwrap();
        let a = parse_path(&p).unwrap();
        assert_eq!(a.points.len(), 2);
        assert_eq!(a.points[0].heart_rate, Some(142));
    }

    #[test]
    fn 普通子元素里的海拔速度心率步频都要读() {
        // 咕咚/华为在 extensions 之外直接写 <ele>/<speed>/<hr>/<cad>，
        // 这几个分支删掉不报错，只是海拔和心率凭空消失。
        let xml = gpx_of(
            r#"<trk><trkseg><trkpt lat="39.9" lon="116.4">
              <ele>52.5</ele><time>2026-11-01T01:00:00Z</time>
              <speed>3.25</speed><hr>151</hr><cad>178</cad>
            </trkpt></trkseg></trk>"#,
        );
        let a = parse_one(&xml);
        let p = &a.points[0];
        assert_eq!(p.altitude, Some(52.5));
        assert_eq!(p.speed, Some(3.25));
        assert_eq!(p.heart_rate, Some(151));
        assert_eq!(p.cadence, Some(178));
    }

    #[test]
    fn 扩展里的速度海拔和步频也认() {
        // Garmin 的 gpxtpx 里是 hr/cad/speed/atemp；别的家叫 cadence。
        let xml = gpx_of(
            r#"<trk><trkseg><trkpt lat="39.9" lon="116.4">
              <time>2026-11-01T01:00:00Z</time>
              <extensions><TPX><Speed>2.5</Speed><Ele>30.5</Ele><cadence>165</cadence></TPX></extensions>
            </trkpt></trkseg></trk>"#,
        );
        let a = parse_one(&xml);
        let p = &a.points[0];
        assert_eq!(p.speed, Some(2.5));
        assert_eq!(p.altitude, Some(30.5));
        assert_eq!(p.cadence, Some(165), "cadence 是 cad 的全称");
    }

    #[test]
    fn 核心元素优先于扩展里的同名值() {
        // 同一个点既写了核心的 <hr>150</hr>，扩展里又有 <hr>180</hr>。
        // 已经读到就不再覆盖，否则同一个点的心率会先 150 再跳到 180。
        let xml = gpx_of(
            r#"<trk><trkseg><trkpt lat="1" lon="2">
              <ele>50</ele><time>2026-11-01T01:00:00Z</time>
              <speed>3.0</speed><hr>150</hr><cad>170</cad>
              <extensions><x><hr>180</hr><cad>190</cad><speed>9.0</speed><ele>99</ele></x></extensions>
            </trkpt></trkseg></trk>"#,
        );
        let p = &parse_one(&xml).points[0];
        assert_eq!(p.heart_rate, Some(150), "核心元素先读到，扩展不能覆盖");
        assert_eq!(p.cadence, Some(170));
        assert_eq!(p.speed, Some(3.0));
        assert_eq!(p.altitude, Some(50.0));
    }

    #[test]
    fn 心率只接受二十五到二五零() {
        // 0 是「没戴心率带」被写成 0，250 以下才是人。两端都算数：
        // 把边界写成开的，25 和 250 会整条记录丢掉。
        assert_eq!(parse_hr("25"), Some(25), "25 是下界，要收");
        assert_eq!(parse_hr("250"), Some(250), "250 是上界，要收");
        assert_eq!(parse_hr("24"), None, "24 不是心率");
        assert_eq!(parse_hr("251"), None);
        assert_eq!(parse_hr("0"), None, "心率带没戴时写 0，不能当 0 显示");
        assert_eq!(parse_hr(" 142 "), Some(142), "两端空白要削");
        assert_eq!(parse_hr("abc"), None);
    }

    #[test]
    fn 步频只接受零到二五五() {
        // 步频存成 u8，超了就溢。0 是合法的（静止/下坡滑行）。
        assert_eq!(parse_u8("0"), Some(0), "0 是合法的步频");
        assert_eq!(parse_u8("255"), Some(255), "上界要收");
        assert_eq!(parse_u8("256"), None, "u8 装不下");
        assert_eq!(parse_u8("-1"), None);
        assert_eq!(parse_u8("180.4"), Some(180), "小数四舍五入");
        assert_eq!(parse_u8("x"), None);
    }

    #[test]
    fn 时间支持带毫秒带时区和不带时区() {
        assert_eq!(
            parse_time("2026-11-01T01:00:00Z").map(crate::activity::tcx::fmt_time),
            Some("2026-11-01T01:00:00.000Z".to_string())
        );
        assert_eq!(
            parse_time("2026-11-01T01:00:00.500Z").map(crate::activity::tcx::fmt_time),
            Some("2026-11-01T01:00:00.500Z".to_string())
        );
        assert_eq!(
            parse_time("2026-11-01T09:00:00+08:00").map(crate::activity::tcx::fmt_time),
            Some("2026-11-01T01:00:00.000Z".to_string()),
            "带时区要换算成 UTC"
        );
        // 没写时区：早于现在的时刻直接当 UTC（换算逻辑见 model::guess_utc）
        assert_eq!(
            parse_time("2026-11-01 01:00:00").map(crate::activity::tcx::fmt_time),
            Some("2026-11-01T01:00:00.000Z".to_string())
        );
        assert_eq!(
            parse_time("2026-11-01T01:00:00").map(crate::activity::tcx::fmt_time),
            Some("2026-11-01T01:00:00.000Z".to_string())
        );
        assert_eq!(parse_time("昨天下午三点"), None);
        assert_eq!(parse_time(""), None);
    }

    #[test]
    fn 乱序的点要排序_开始时间取最早的那个() {
        // 文档里第一个点是 01:30，最早的是 01:00。先取 first 再排序会让
        // 整场活动晚半小时，且不报错。
        let xml = gpx_of(
            r#"<trk><trkseg>
              <trkpt lat="39.9" lon="116.4"><time>2026-11-01T01:30:00Z</time></trkpt>
              <trkpt lat="39.9" lon="116.4"><time>2026-11-01T01:00:00Z</time></trkpt>
            </trkseg></trk>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(
            crate::activity::tcx::fmt_time(a.start),
            "2026-11-01T01:00:00.000Z"
        );
        assert_eq!(
            a.points[0].time.map(crate::activity::tcx::fmt_time),
            Some("2026-11-01T01:00:00.000Z".to_string()),
            "点也要按时间排好"
        );
    }

    #[test]
    fn 多条轨迹要全部读进来() {
        // 按「暂停」切段、或者热身和正赛分开记时，文件里会有多个 <trk>。
        // 只读第一条 = 后半场静默消失，而用户以为导成功了。
        let xml = gpx_of(
            r#"<trk><type>running</type><trkseg>
              <trkpt lat="39.9" lon="116.4"><time>2026-11-01T01:00:00Z</time></trkpt>
            </trkseg></trk>
            <trk><trkseg>
              <trkpt lat="39.91" lon="116.4"><time>2026-11-01T01:10:00Z</time></trkpt>
            </trkseg></trk>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(a.points.len(), 2, "两条轨迹的点都要在");
        assert_eq!(a.duration_secs(), 600, "跨段的时长要连起来");
        assert_eq!(a.sport, Sport::Running);
    }

    #[test]
    fn 运动类型从type读_没写就按跑步() {
        let walk = gpx_of(
            r#"<trk><type>walking</type><trkseg>
              <trkpt lat="1" lon="2"><time>2026-11-01T01:00:00Z</time></trkpt>
            </trkseg></trk>"#,
        );
        assert_eq!(parse_one(&walk).sport, Sport::Walking);

        let bare = gpx_of(
            r#"<trk><trkseg>
              <trkpt lat="1" lon="2"><time>2026-11-01T01:00:00Z</time></trkpt>
            </trkseg></trk>"#,
        );
        assert_eq!(parse_one(&bare).sport, Sport::Running, "没说就按跑步");
    }

    #[test]
    fn 时间只写在metadata里也能找到() {
        let xml = gpx_of(
            r#"<metadata><time>2026-11-01T05:00:00Z</time></metadata>
            <trk><trkseg><trkpt lat="1" lon="2"><ele>10</ele></trkpt></trkseg></trk>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(
            crate::activity::tcx::fmt_time(a.start),
            "2026-11-01T05:00:00.000Z",
            "点没时间时退到 metadata"
        );
        assert_eq!(a.points.len(), 1, "有坐标的点仍然要保留");
    }

    #[test]
    fn 既没时间也没坐标的点要丢掉() {
        let xml = gpx_of(
            r#"<trk><trkseg>
              <trkpt><ele>10</ele></trkpt>
              <trkpt lat="1" lon="2"><time>2026-11-01T01:00:00Z</time></trkpt>
            </trkseg></trk>"#,
        );
        assert_eq!(parse_one(&xml).points.len(), 1);
    }

    #[test]
    fn 坐标写坏了当没有坐标_但点还留着() {
        // 有的导出把 lat 写成 "39.9N"。读不出来不该让整条轨迹失败，
        // 但也不能编一个 0——0,0 在几内亚湾，地图上会画出一条飞线。
        let xml = gpx_of(
            r#"<trk><trkseg><trkpt lat="39.9N" lon="116.4">
              <time>2026-11-01T01:00:00Z</time>
            </trkpt></trkseg></trk>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(a.points.len(), 1, "有点时间就还是一条有效的记录");
        assert_eq!(a.points[0].lat, None);
        assert_eq!(a.points[0].lon, Some(116.4));
        assert!(!a.points[0].has_position(), "缺一半不算有位置");
    }

    #[test]
    fn 没有轨迹和轨迹为空说的是两件事() {
        // 前者要换个文件（路线不是活动），后者是文件本身被裁空了。
        let err = parse_str(&gpx_of("<rte/>"), &PathBuf::from("x.gpx"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("没有轨迹"), "{err}");
        assert!(err.contains("路线"), "要提示可能是路线文件：{err}");

        let err = parse_str(&gpx_of("<trk><trkseg/></trk>"), &PathBuf::from("x.gpx"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("没有可用的轨迹点"), "{err}");
    }

    #[test]
    fn 没有时间戳要说清佳明为什么收不了() {
        let xml = gpx_of(r#"<trk><trkseg><trkpt lat="1" lon="2"/></trkseg></trk>"#);
        let err = parse_str(&xml, &PathBuf::from("x.gpx"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("时间戳"), "{err}");
        assert!(err.contains("哪一天"), "要说清为什么需要时间：{err}");
    }
}
