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
    let mut first_err: Option<anyhow::Error> = None;
    for node in root
        .descendants()
        .filter(|n| n.tag_name().name() == "Activity")
    {
        match parse_activity(node, path) {
            Ok(a) => out.push(a),
            // 单个坏活动不该让整包失败；但全都坏的时候必须把原因带出去——
            // 只报「没有可用的运动记录」，用户不知道是自己的文件缺了字段。
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }
    if out.is_empty() {
        return Err(match first_err {
            Some(e) => anyhow!("这个 TCX 里没有可用的运动记录（{e}）"),
            None => anyhow!("这个 TCX 里没有可用的运动记录"),
        });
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
        let mut lap_distance: f64 = 0.0;
        let mut lap_duration: f64 = 0.0;
        let mut lap_calories = 0u32;
        let mut lap_avg_hr = None;
        let mut lap_max_hr = None;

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
    }

    // 先排序再取开始时间。原来先取「文档里第一个点的时间」再排序，轨迹点
    // 若是倒序或按圈交错写的，开始时间就成了中间某个时刻——整场活动整体
    // 平移几十分钟，而用户完全看不出来。
    points.sort_by_key(|p| p.time);

    let start = points
        .first()
        .and_then(|p| p.time)
        .or(id_time)
        .or_else(|| {
            node.children()
                .find(|n| n.tag_name().name() == "Lap")
                .and_then(|l| l.attribute("StartTime"))
                .and_then(parse_time)
        })
        .ok_or_else(|| anyhow!("活动没有开始时间"))?;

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

    // ------------------------------------------------------------ 解析：字段与优先级
    //
    // 上面 5 条只覆盖了「一条正常记录能不能读出来」。变异测试在这块漏 23 个，
    // 绝大多数是**删除 match 分支**——因为没人断言过坐标、海拔、单点距离。
    // 这些字段读丢了不会报错，只会让写回 Connect 的活动在地图上消失、
    // 爬升变成 0；而「时长用文件的还是用点算的」选错则会差出暂停的那几分钟。

    fn tcx_with(activities: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<TrainingCenterDatabase xmlns="http://www.garmin.com/xmlschemas/TrainingCenterDatabase/v2">
  <Activities>{activities}</Activities>
</TrainingCenterDatabase>"#
        )
    }

    fn one_activity(body: &str) -> String {
        tcx_with(&format!(r#"<Activity Sport="Running">{body}</Activity>"#))
    }

    fn parse_one(xml: &str) -> Activity {
        parse_str(xml, &PathBuf::from("t.tcx")).unwrap().remove(0)
    }

    #[test]
    fn 从文件读入和从字符串解析一致() {
        // parse_str 被整个换成 `Ok(vec![])` 时只有这条会红：别的测试都不碰磁盘。
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.tcx");
        std::fs::write(&p, SAMPLE).unwrap();
        let v = parse_path(&p).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].points.len(), 2);
        assert_eq!(v[0].summary.distance_m, Some(5000.0));
    }

    #[test]
    fn 轨迹点的坐标海拔和累计距离都要读出来() {
        // 这三项读丢了不会报错：地图上没有轨迹、爬升显示 0、距离退化成大圆累加。
        let v = parse_str(SAMPLE, &PathBuf::from("t.tcx")).unwrap();
        let p = &v[0].points[0];
        assert_eq!(p.lat, Some(39.9), "纬度");
        assert_eq!(p.lon, Some(116.4), "经度");
        assert!(p.has_position(), "两个坐标都有才算有位置");
        assert_eq!(p.altitude, Some(45.0), "海拔");
        assert_eq!(p.distance, Some(0.0), "累计距离");
    }

    #[test]
    fn 缺时间的轨迹点要丢掉() {
        // Time 是轨迹点唯一的定位依据：没有它，坐标不知道该插在哪一秒。
        let xml = one_activity(
            r#"<Id>2026-11-01T01:00:00Z</Id>
        <Lap StartTime="2026-11-01T01:00:00Z">
          <TotalTimeSeconds>60</TotalTimeSeconds>
          <Track>
            <Trackpoint><HeartRateBpm><Value>120</Value></HeartRateBpm></Trackpoint>
            <Trackpoint><Time>2026-11-01T01:01:00Z</Time></Trackpoint>
          </Track>
        </Lap>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(a.points.len(), 1, "没有 Time 的点留不下来");
        assert_eq!(a.points[0].heart_rate, None);
    }

    #[test]
    fn 扩展里有多个速度时取第一个() {
        // 有些导出工具会同时写 TPX 的 Speed 和另一个扩展里的速度。
        // 取到后面那个（比如瞬时冲刺值）会让整条速度曲线失真。
        let xml = one_activity(
            r#"<Id>2026-11-01T01:00:00Z</Id>
        <Lap StartTime="2026-11-01T01:00:00Z">
          <TotalTimeSeconds>60</TotalTimeSeconds>
          <Track>
            <Trackpoint>
              <Time>2026-11-01T01:00:00Z</Time>
              <Extensions><TPX><Speed>2.8</Speed><Speed>99.9</Speed></TPX></Extensions>
            </Trackpoint>
          </Track>
        </Lap>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(a.points[0].speed, Some(2.8), "第一个 Speed 才是真的");
    }

    #[test]
    fn 时长以文件写的为准_不用轨迹点的时间跨度() {
        // 轨迹点跨 1800 秒，但 TotalTimeSeconds 只写 600——中间的暂停不计时。
        // 用点的时间跨度会把「跑 10 分钟歇 20 分钟」算成 30 分钟。
        let xml = one_activity(
            r#"<Id>2026-11-01T01:00:00Z</Id>
        <Lap StartTime="2026-11-01T01:00:00Z">
          <TotalTimeSeconds>600</TotalTimeSeconds>
          <DistanceMeters>2000</DistanceMeters>
          <Track>
            <Trackpoint><Time>2026-11-01T01:00:00Z</Time></Trackpoint>
            <Trackpoint><Time>2026-11-01T01:30:00Z</Time></Trackpoint>
          </Track>
        </Lap>"#,
        );
        assert_eq!(parse_one(&xml).duration_secs(), 600);
    }

    #[test]
    fn 卡路里以文件写的为准_不用估算() {
        // 5 公里按 65kg 估算约 325 千卡；文件写 120 就得是 120，且标成「不是估的」。
        let xml = one_activity(
            r#"<Id>2026-11-01T01:00:00Z</Id>
        <Lap StartTime="2026-11-01T01:00:00Z">
          <TotalTimeSeconds>1800</TotalTimeSeconds>
          <DistanceMeters>5000</DistanceMeters>
          <Calories>120</Calories>
        </Lap>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(a.summary.calories, Some(120));
        assert_eq!(a.calories_or_estimate(), (120, false), "有真值就不该估算");
    }

    #[test]
    fn 只有距离没有时长的圈也算一圈() {
        // 室内跑步机导出的文件常常不给 TotalTimeSeconds。
        // 把它当「空圈」扔掉，距离就整段没了。
        let xml = one_activity(
            r#"<Id>2026-11-01T01:00:00Z</Id>
        <Lap StartTime="2026-11-01T01:00:00Z"><DistanceMeters>800</DistanceMeters></Lap>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(a.summary.distance_m, Some(800.0));
        assert_eq!(a.summary.duration_secs, Some(0));
    }

    #[test]
    fn 只有时长没有距离的圈也算一圈() {
        let xml = one_activity(
            r#"<Id>2026-11-01T01:00:00Z</Id>
        <Lap StartTime="2026-11-01T01:00:00Z"><TotalTimeSeconds>900</TotalTimeSeconds></Lap>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(a.summary.duration_secs, Some(900));
        assert_eq!(a.summary.distance_m, Some(0.0));
    }

    #[test]
    fn 全零的圈不计入摘要() {
        // 佳明的文件里常有「过渡圈」「手动打点圈」：时长距离都是 0。
        // 把它算进去会让多圈求和的圈数变多，摘要凭空多个 0。
        let xml = one_activity(
            r#"<Id>2026-11-01T01:00:00Z</Id>
        <Lap StartTime="2026-11-01T01:00:00Z">
          <TotalTimeSeconds>0</TotalTimeSeconds><DistanceMeters>0</DistanceMeters>
        </Lap>"#,
        );
        assert_eq!(parse_one(&xml).summary.duration_secs, None);
    }

    #[test]
    fn 卡路里是零的圈不写成零卡() {
        // 0 卡不是「消耗零卡」，是没有数据。写成 Some(0) 会让估算逻辑也失效
        // （calories_or_estimate 只在 None 时估算 → 用户看到 0 卡）。
        let xml = one_activity(
            r#"<Id>2026-11-01T01:00:00Z</Id>
        <Lap StartTime="2026-11-01T01:00:00Z">
          <TotalTimeSeconds>600</TotalTimeSeconds><DistanceMeters>2000</DistanceMeters>
          <Calories>0</Calories>
        </Lap>"#,
        );
        assert_eq!(parse_one(&xml).summary.calories, None);
    }

    #[test]
    fn 多圈时求和_平均心率不硬算() {
        // 两圈心率不同，简单平均是错的（应该按时间加权）。这里宁可留空，
        // 让 avg_heart_rate() 从轨迹点算。
        let xml = one_activity(
            r#"<Id>2026-11-01T01:00:00Z</Id>
        <Lap StartTime="2026-11-01T01:00:00Z">
          <TotalTimeSeconds>600</TotalTimeSeconds><DistanceMeters>2000</DistanceMeters>
          <Calories>100</Calories>
          <AverageHeartRateBpm><Value>140</Value></AverageHeartRateBpm>
          <MaximumHeartRateBpm><Value>160</Value></MaximumHeartRateBpm>
        </Lap>
        <Lap StartTime="2026-11-01T01:10:00Z">
          <TotalTimeSeconds>300</TotalTimeSeconds><DistanceMeters>1000</DistanceMeters>
          <Calories>50</Calories>
          <AverageHeartRateBpm><Value>150</Value></AverageHeartRateBpm>
          <MaximumHeartRateBpm><Value>170</Value></MaximumHeartRateBpm>
        </Lap>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(a.summary.duration_secs, Some(900), "时长求和");
        assert_eq!(a.summary.distance_m, Some(3000.0), "距离求和");
        assert_eq!(a.summary.calories, Some(150), "卡路里求和");
        assert_eq!(a.summary.avg_heart_rate, None, "多圈平均值不能简单相加");
        assert_eq!(a.summary.max_heart_rate, Some(170), "最大值取各圈最大");
    }

    #[test]
    fn 多圈都没写卡路里时留空而不是零() {
        // 两圈都没给 Calories，求和结果是 0。写成 Some(0) 会让估算也失效
        // （calories_or_estimate 只在 None 时估算），用户最后看到「0 千卡」。
        let xml = one_activity(
            r#"<Id>2026-11-01T01:00:00Z</Id>
        <Lap StartTime="2026-11-01T01:00:00Z">
          <TotalTimeSeconds>600</TotalTimeSeconds><DistanceMeters>2000</DistanceMeters>
        </Lap>
        <Lap StartTime="2026-11-01T01:10:00Z">
          <TotalTimeSeconds>300</TotalTimeSeconds><DistanceMeters>1000</DistanceMeters>
        </Lap>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(a.summary.calories, None);
        assert_eq!(a.summary.duration_secs, Some(900), "别的字段不受影响");
    }

    #[test]
    fn 没有id和轨迹点时用圈的起跑时刻() {
        // 有些导出工具不写 Id，轨迹点也可能被裁掉，只剩 Lap 的 StartTime。
        let xml = one_activity(
            r#"<Lap StartTime="2026-11-01T02:00:00Z"><TotalTimeSeconds>600</TotalTimeSeconds></Lap>"#,
        );
        assert_eq!(fmt_time(parse_one(&xml).start), "2026-11-01T02:00:00.000Z");
    }

    #[test]
    fn 没有轨迹点和圈时刻时用id() {
        let xml = one_activity(r#"<Id>2026-11-01T03:00:00Z</Id>"#);
        assert_eq!(fmt_time(parse_one(&xml).start), "2026-11-01T03:00:00.000Z");
    }

    #[test]
    fn 乱序的轨迹点要排序_开始时间取最早的那个() {
        // 文档里第一个点是 01:30，最早的却是 01:00。先取 first() 再排序的话，
        // 整场活动会晚半小时，而且完全没有报错。
        let xml = one_activity(
            r#"<Lap><Track>
          <Trackpoint><Time>2026-11-01T01:30:00Z</Time></Trackpoint>
          <Trackpoint><Time>2026-11-01T01:00:00Z</Time></Trackpoint>
        </Track></Lap>"#,
        );
        let a = parse_one(&xml);
        assert_eq!(fmt_time(a.start), "2026-11-01T01:00:00.000Z");
        assert_eq!(
            a.points[0].time.map(fmt_time).as_deref(),
            Some("2026-11-01T01:00:00.000Z"),
            "点也要按时间排好"
        );
    }

    #[test]
    fn 一个坏活动不该拖垮整包() {
        // 一个包里可能既有正常的活动，也有一条缺了所有时间来源的残片。
        let xml = tcx_with(
            r#"<Activity><Lap><TotalTimeSeconds>60</TotalTimeSeconds></Lap></Activity>
        <Activity Sport="Running"><Id>2026-11-01T01:00:00Z</Id></Activity>"#,
        );
        let v = parse_str(&xml, &PathBuf::from("t.tcx")).unwrap();
        assert_eq!(v.len(), 1, "好的那条要留下");
    }

    #[test]
    fn 全都坏的时候要说清是缺什么() {
        // 只说「没有可用的运动记录」，用户会以为文件选错了；把第一个活动的原因
        // 带出来，才知道是「缺开始时间」，换个导出方式就好。
        let xml =
            tcx_with(r#"<Activity><Lap><TotalTimeSeconds>60</TotalTimeSeconds></Lap></Activity>"#);
        let err = parse_str(&xml, &PathBuf::from("t.tcx"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("没有可用的运动记录"), "{err}");
        assert!(err.contains("开始时间"), "要带上具体原因：{err}");
    }

    #[test]
    fn 空包和坏xml给的建议不一样() {
        // 「文件坏了」该重新导一次；「里面没活动」该换个文件。
        let empty = tcx_with("");
        let err = parse_str(&empty, &PathBuf::from("t.tcx"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("没有可用的运动记录"), "{err}");
        assert!(!err.contains("（"), "没有活动时不该带一个空的原因：{err}");

        let broken = "<TrainingCenterDatabase><Activities></TrainingCenterDatabase>";
        let err = parse_str(broken, &PathBuf::from("t.tcx"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("TCX 格式有问题"), "{err}");
    }

    #[test]
    fn 没写运动类型时按跑步算() {
        let xml = tcx_with(r#"<Activity><Id>2026-11-01T01:00:00Z</Id></Activity>"#);
        assert_eq!(parse_one(&xml).sport, Sport::Running);

        let bike = tcx_with(r#"<Activity Sport="Biking"><Id>2026-11-01T01:00:00Z</Id></Activity>"#);
        let a = parse_one(&bike);
        assert_eq!(a.sport, Sport::Cycling);
        assert!(
            write_tcx(&a).contains(r#"Activity Sport="Biking""#),
            "写回时要保持骑行，不能一律写成 Running"
        );
    }

    // ------------------------------------------------------------ 写出：不编数据
    //
    // 写出侧最怕「补零」：坐标缺一半就写半个点、没有心率就写 0，佳明都会照收，
    // 然后在 App 里画出一条不存在的轨迹。

    fn empty_activity() -> Activity {
        Activity::new(
            DateTime::parse_from_rfc3339("2026-11-01T01:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            Sport::Running,
            SourceKind::Gpx,
            PathBuf::from("x.gpx"),
        )
    }

    fn at(s: &str) -> Option<DateTime<Utc>> {
        Some(DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc))
    }

    #[test]
    fn 坐标缺一半就不写位置节点() {
        let mut a = empty_activity();
        a.points = vec![
            TrackPoint {
                time: at("2026-11-01T01:00:00Z"),
                lat: Some(39.9),
                lon: None,
                ..Default::default()
            },
            TrackPoint {
                time: at("2026-11-01T01:00:01Z"),
                lat: Some(39.123456789),
                lon: Some(116.4),
                ..Default::default()
            },
        ];
        let xml = write_tcx(&a);
        assert_eq!(
            xml.matches("<Position>").count(),
            1,
            "只有一半坐标时不能写半个点"
        );
        assert!(
            xml.contains("<LatitudeDegrees>39.1234568</LatitudeDegrees>"),
            "坐标保留 7 位小数（约 1 厘米）：\n{xml}"
        );
    }

    #[test]
    fn 没有时间的轨迹点不写进文件() {
        // 写出去的点没有 Time，佳明会整段丢掉，还可能判定文件非法。
        let mut a = empty_activity();
        a.points = vec![
            TrackPoint {
                time: None,
                lat: Some(39.9),
                lon: Some(116.4),
                ..Default::default()
            },
            TrackPoint {
                time: at("2026-11-01T01:00:00Z"),
                ..Default::default()
            },
        ];
        let xml = write_tcx(&a);
        assert_eq!(xml.matches("<Trackpoint>").count(), 1);
    }

    #[test]
    fn 没有心率就不写心率节点() {
        // 写 0 会被读成「心率 0」，整条曲线掉到底——比不写更坏。
        let mut a = empty_activity();
        a.points = vec![TrackPoint {
            time: at("2026-11-01T01:00:00Z"),
            ..Default::default()
        }];
        let xml = write_tcx(&a);
        assert!(!xml.contains("<HeartRateBpm>"), "没有心率就别写：\n{xml}");
        assert!(!xml.contains("<AverageHeartRateBpm>"));
        assert!(!xml.contains("<MaximumHeartRateBpm>"));
        assert!(!xml.contains("<Cadence>"), "没有步频也别写");
    }

    #[test]
    fn 时间写成毫秒加z() {
        // 佳明要求 UTC 带毫秒；写成 +08:00 或秒级都会被拒或错时区。
        let t = DateTime::parse_from_rfc3339("2026-11-01T01:00:00.123456Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(fmt_time(t), "2026-11-01T01:00:00.123Z");
    }
}
