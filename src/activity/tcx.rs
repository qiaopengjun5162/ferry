//! TCX 解析与写出。
//!
//! 为什么以 TCX 为主：GPX 只有轨迹，TCX 才带心率、步频、距离，
//! 而 Garmin Connect 三种都收，所以「整理包」统一输出 TCX，信息不丢。

use super::gpx::parse_time;
use super::model::{Activity, SourceKind, Sport, Summary, TrackPoint};
use anyhow::{Context, Result, anyhow};
use chrono::{DateTime, SecondsFormat, Utc};
use roxmltree::Node;
use std::path::Path;

/// 一个 TCX 里可能装了多次运动，所以返回列表。
pub fn parse_path(path: &Path) -> Result<Vec<Activity>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("读不了 {}", path.display()))?;
    parse_str(&text, path)
}

pub fn parse_str(text: &str, path: &Path) -> Result<Vec<Activity>> {
    let doc = roxmltree::Document::parse(text).map_err(|e| anyhow!("TCX 格式有问题: {e}"))?;
    let root = doc.root_element();

    let mut out = Vec::new();
    for node in root
        .descendants()
        .filter(|n| n.tag_name().name() == "Activity")
    {
        match parse_activity(node, path) {
            Ok(a) => out.push(a),
            Err(_) => continue, // 单个坏活动不该让整包失败
        }
    }
    if out.is_empty() {
        return Err(anyhow!("这个 TCX 里没有可用的运动记录"));
    }
    Ok(out)
}

fn parse_activity(node: Node, path: &Path) -> Result<Activity> {
    let sport = node
        .attribute("Sport")
        .map(Sport::parse)
        .unwrap_or(Sport::Running);

    let id_time = node
        .children()
        .find(|n| n.tag_name().name() == "Id")
        .and_then(|n| n.text())
        .and_then(parse_time);

    let mut points = Vec::new();
    let mut laps = Vec::new();

    for lap in node.children().filter(|n| n.tag_name().name() == "Lap") {
        let lap_start = lap.attribute("StartTime").and_then(parse_time);
        let mut lap_distance: f64 = 0.0;
        let mut lap_duration: f64 = 0.0;
        let mut lap_calories = 0u32;
        let mut lap_avg_hr = None;
        let mut lap_max_hr = None;
        let mut first_lap_point = None;

        for child in lap.children().filter(|n| n.is_element()) {
            let text = child.text().unwrap_or("").trim();
            match child.tag_name().name() {
                "TotalTimeSeconds" => lap_duration = text.parse().unwrap_or(0.0),
                "DistanceMeters" => lap_distance = text.parse().unwrap_or(0.0),
                "Calories" => lap_calories = text.parse().unwrap_or(0),
                "AverageHeartRateBpm" => lap_avg_hr = child_value(child),
                "MaximumHeartRateBpm" => lap_max_hr = child_value(child),
                "Track" => {
                    for tp in child
                        .children()
                        .filter(|n| n.tag_name().name() == "Trackpoint")
                    {
                        if let Some(p) = parse_trackpoint(tp) {
                            if first_lap_point.is_none() {
                                first_lap_point = p.time;
                            }
                            points.push(p);
                        }
                    }
                }
                _ => {}
            }
        }

        if lap_duration > 0.0 || lap_distance > 0.0 {
            laps.push(Summary {
                duration_secs: Some(lap_duration.round() as u32),
                distance_m: Some(lap_distance),
                calories: if lap_calories > 0 {
                    Some(lap_calories)
                } else {
                    None
                },
                avg_heart_rate: lap_avg_hr,
                max_heart_rate: lap_max_hr,
            });
        }
        let _ = lap_start.or(first_lap_point);
    }

    let start = points
        .iter()
        .find_map(|p| p.time)
        .or(id_time)
        .or_else(|| {
            node.children()
                .find(|n| n.tag_name().name() == "Lap")
                .and_then(|l| l.attribute("StartTime"))
                .and_then(parse_time)
        })
        .ok_or_else(|| anyhow!("活动没有开始时间"))?;

    points.sort_by_key(|p| p.time);

    let summary = merge_summaries(&laps);
    let mut act = Activity::new(start, sport, SourceKind::Tcx, path.to_path_buf());
    act.points = points;
    act.summary = summary;
    Ok(act)
}

fn child_value(node: Node) -> Option<u8> {
    node.children()
        .find(|n| n.tag_name().name() == "Value")
        .and_then(|n| n.text())
        .and_then(|t| t.trim().parse::<u32>().ok())
        .and_then(|v| u8::try_from(v).ok())
}

fn parse_trackpoint(node: Node) -> Option<TrackPoint> {
    let mut tp = TrackPoint::default();
    for child in node.children().filter(|n| n.is_element()) {
        match child.tag_name().name() {
            "Time" => tp.time = child.text().and_then(parse_time),
            "Position" => {
                for p in child.children().filter(|n| n.is_element()) {
                    let v = p.text().and_then(|t| t.trim().parse::<f64>().ok());
                    match p.tag_name().name() {
                        "LatitudeDegrees" => tp.lat = v,
                        "LongitudeDegrees" => tp.lon = v,
                        _ => {}
                    }
                }
            }
            "AltitudeMeters" => tp.altitude = child.text().and_then(|t| t.trim().parse().ok()),
            "DistanceMeters" => tp.distance = child.text().and_then(|t| t.trim().parse().ok()),
            "HeartRateBpm" => tp.heart_rate = child_value(child),
            "Cadence" => tp.cadence = child.text().and_then(|t| t.trim().parse().ok()),
            "Extensions" => {
                for d in child.descendants().filter(|n| n.is_element()) {
                    match d.tag_name().name() {
                        "Speed" if tp.speed.is_none() => {
                            tp.speed = d.text().and_then(|t| t.trim().parse().ok())
                        }
                        "Watts" => {}
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    // TCX 的 Trackpoint 必须有 Time，没有的只能丢
    tp.time?;
    Some(tp)
}

fn merge_summaries(laps: &[Summary]) -> Summary {
    if laps.is_empty() {
        return Summary::default();
    }
    if laps.len() == 1 {
        return laps[0].clone();
    }
    let duration: u32 = laps.iter().filter_map(|l| l.duration_secs).sum();
    let distance: f64 = laps.iter().filter_map(|l| l.distance_m).sum();
    let calories: u32 = laps.iter().filter_map(|l| l.calories).sum();
    Summary {
        duration_secs: Some(duration),
        distance_m: Some(distance),
        calories: if calories > 0 { Some(calories) } else { None },
        // 多圈时平均值没法简单加权，交给轨迹点去算
        avg_heart_rate: None,
        max_heart_rate: laps.iter().filter_map(|l| l.max_heart_rate).max(),
    }
}

/// 生成一份 Garmin Connect 能吃下的 TCX。
/// 没心率就不写心率节点，不编数据；卡路里缺失时用估算值，报告里会说明。
pub fn write_tcx(act: &Activity) -> String {
    let sport = act.sport.to_tcx();
    let start = fmt_time(act.start);
    let dur = act.duration_secs();
    let dist = act.distance_m();
    let (cal, _) = act.calories_or_estimate();

    let mut s = String::with_capacity(2048 + act.points.len() * 220);
    s.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    s.push_str("<TrainingCenterDatabase xmlns=\"http://www.garmin.com/xmlschemas/TrainingCenterDatabase/v2\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:schemaLocation=\"http://www.garmin.com/xmlschemas/TrainingCenterDatabase/v2 http://www.garmin.com/xmlschemas/TrainingCenterDatabasev2.xsd\">\n");
    s.push_str("  <Activities>\n");
    s.push_str(&format!("    <Activity Sport=\"{sport}\">\n"));
    s.push_str(&format!("      <Id>{start}</Id>\n"));
    s.push_str(&format!("      <Lap StartTime=\"{start}\">\n"));
    s.push_str(&format!(
        "        <TotalTimeSeconds>{dur}</TotalTimeSeconds>\n"
    ));
    s.push_str(&format!(
        "        <DistanceMeters>{dist:.2}</DistanceMeters>\n"
    ));
    s.push_str(&format!("        <Calories>{cal}</Calories>\n"));
    if let Some(hr) = act.avg_heart_rate() {
        s.push_str(&format!(
            "        <AverageHeartRateBpm><Value>{hr}</Value></AverageHeartRateBpm>\n"
        ));
    }
    if let Some(hr) = act.max_heart_rate() {
        s.push_str(&format!(
            "        <MaximumHeartRateBpm><Value>{hr}</Value></MaximumHeartRateBpm>\n"
        ));
    }
    s.push_str("        <Intensity>Active</Intensity>\n");
    if let Some(cad) = act.avg_cadence() {
        s.push_str(&format!("        <Cadence>{cad}</Cadence>\n"));
    }
    s.push_str("        <TriggerMethod>Manual</TriggerMethod>\n");

    if !act.points.is_empty() {
        s.push_str("        <Track>\n");
        for p in &act.points {
            let Some(t) = p.time else { continue };
            s.push_str("          <Trackpoint>\n");
            s.push_str(&format!("            <Time>{}</Time>\n", fmt_time(t)));
            if let (Some(lat), Some(lon)) = (p.lat, p.lon) {
                s.push_str(&format!(
                    "            <Position><LatitudeDegrees>{lat:.7}</LatitudeDegrees><LongitudeDegrees>{lon:.7}</LongitudeDegrees></Position>\n"
                ));
            }
            if let Some(ele) = p.altitude {
                s.push_str(&format!(
                    "            <AltitudeMeters>{ele:.1}</AltitudeMeters>\n"
                ));
            }
            if let Some(d) = p.distance {
                s.push_str(&format!(
                    "            <DistanceMeters>{d:.2}</DistanceMeters>\n"
                ));
            }
            if let Some(hr) = p.heart_rate {
                s.push_str(&format!(
                    "            <HeartRateBpm><Value>{hr}</Value></HeartRateBpm>\n"
                ));
            }
            if let Some(cad) = p.cadence {
                s.push_str(&format!("            <Cadence>{cad}</Cadence>\n"));
            }
            s.push_str("          </Trackpoint>\n");
        }
        s.push_str("        </Track>\n");
    }

    s.push_str("      </Lap>\n");
    s.push_str("    </Activity>\n");
    s.push_str("  </Activities>\n");
    s.push_str("  <Author xsi:type=\"Application_t\">\n");
    s.push_str("    <Name>Ferry</Name>\n");
    s.push_str("    <Build><Version><VersionMajor>0</VersionMajor><VersionMinor>2</VersionMinor><BuildMajor>0</BuildMajor><BuildMinor>0</BuildMinor></Version></Build>\n");
    s.push_str("    <LangID>en</LangID>\n");
    s.push_str("    <PartNumber>000-00000-00</PartNumber>\n");
    s.push_str("  </Author>\n");
    s.push_str("</TrainingCenterDatabase>\n");
    s
}

pub fn fmt_time(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// 给人看的摘要行，测试和报告都用它。
pub fn describe(act: &Activity) -> String {
    format!("{}（{} 个轨迹点）", act.brief(), act.points.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<TrainingCenterDatabase xmlns="http://www.garmin.com/xmlschemas/TrainingCenterDatabase/v2">
  <Activities>
    <Activity Sport="Running">
      <Id>2026-11-01T01:00:00Z</Id>
      <Lap StartTime="2026-11-01T01:00:00Z">
        <TotalTimeSeconds>1800</TotalTimeSeconds>
        <DistanceMeters>5000.0</DistanceMeters>
        <Calories>320</Calories>
        <AverageHeartRateBpm><Value>148</Value></AverageHeartRateBpm>
        <MaximumHeartRateBpm><Value>171</Value></MaximumHeartRateBpm>
        <Intensity>Active</Intensity>
        <TriggerMethod>Manual</TriggerMethod>
        <Track>
          <Trackpoint>
            <Time>2026-11-01T01:00:00Z</Time>
            <Position><LatitudeDegrees>39.9000</LatitudeDegrees><LongitudeDegrees>116.4000</LongitudeDegrees></Position>
            <AltitudeMeters>45.0</AltitudeMeters>
            <DistanceMeters>0.0</DistanceMeters>
            <HeartRateBpm><Value>140</Value></HeartRateBpm>
            <Cadence>168</Cadence>
            <Extensions><TPX xmlns="http://www.garmin.com/xmlschemas/ActivityExtension/v2"><Speed>2.8</Speed></TPX></Extensions>
          </Trackpoint>
          <Trackpoint>
            <Time>2026-11-01T01:30:00Z</Time>
            <HeartRateBpm><Value>160</Value></HeartRateBpm>
          </Trackpoint>
        </Track>
      </Lap>
    </Activity>
  </Activities>
</TrainingCenterDatabase>"#;

    #[test]
    fn parses_lap_and_trackpoints() {
        let v = parse_str(SAMPLE, &PathBuf::from("t.tcx")).unwrap();
        assert_eq!(v.len(), 1);
        let a = &v[0];
        assert_eq!(a.points.len(), 2);
        assert_eq!(a.points[0].heart_rate, Some(140));
        assert_eq!(a.points[0].cadence, Some(168));
        assert_eq!(a.points[0].speed, Some(2.8));
        assert_eq!(a.duration_secs(), 1800);
        assert_eq!(a.distance_m(), 5000.0);
        assert_eq!(a.avg_heart_rate(), Some(148));
        assert_eq!(a.max_heart_rate(), Some(171));
    }

    #[test]
    fn write_then_read_roundtrip() {
        let a = parse_str(SAMPLE, &PathBuf::from("t.tcx"))
            .unwrap()
            .remove(0);
        let xml = write_tcx(&a);
        let back = parse_str(&xml, &PathBuf::from("out.tcx"))
            .unwrap()
            .remove(0);
        assert_eq!(back.sport, a.sport);
        assert_eq!(back.duration_secs(), a.duration_secs());
        assert!((back.distance_m() - a.distance_m()).abs() < 1.0);
        assert_eq!(back.points.len(), a.points.len());
        assert_eq!(back.points[0].heart_rate, a.points[0].heart_rate);
    }

    #[test]
    fn 作者要写成application_t不然佳明拒收() {
        // 2026-11-30 实测：`<Author xsi:type="Device_t">` 的文件，佳明上传接口
        // 一律回 500「An unexpected error occurred while processing the file.」，
        // 换成 Application_t（带 Build / LangID / PartNumber）就收下了（202）。
        // 这个字段错了不会在本地报任何错，只在真账号上传时炸——
        // 之前 `ferry run connect` 就是这么 100% 失败的。
        let a = parse_str(SAMPLE, &PathBuf::from("t.tcx"))
            .unwrap()
            .remove(0);
        let xml = write_tcx(&a);
        assert!(
            xml.contains(r#"<Author xsi:type="Application_t">"#),
            "Author 必须是 Application_t：\n{xml}"
        );
        assert!(
            !xml.contains(r#"Author xsi:type="Device_t""#),
            "Device_t 是「录这条活动的设备」，不是作者"
        );
        for tag in ["<LangID>", "<PartNumber>", "<Build>"] {
            assert!(xml.contains(tag), "Application_t 要求 {tag}：\n{xml}");
        }
    }

    #[test]
    fn empty_activity_still_writes_valid_shell() {
        let a = Activity::new(
            DateTime::parse_from_rfc3339("2026-11-01T01:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            Sport::Running,
            SourceKind::Gpx,
            PathBuf::from("x.gpx"),
        );
        let xml = write_tcx(&a);
        assert!(xml.contains("<TotalTimeSeconds>0</TotalTimeSeconds>"));
        assert!(xml.contains("Activity Sport=\"Running\""));
        assert!(!xml.contains("<Track>"));
    }

    #[test]
    fn describe_has_km_and_points() {
        let a = parse_str(SAMPLE, &PathBuf::from("t.tcx"))
            .unwrap()
            .remove(0);
        let d = describe(&a);
        assert!(d.contains("5.00 km"), "{d}");
        assert!(d.contains("2 个轨迹点"), "{d}");
    }
}
