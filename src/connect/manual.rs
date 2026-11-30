//! 手动添加活动：佳明网页上那张表单的字段，一次一条。
//!
//! 成绩单走这条路——不伪造 FIT 冒充真实跑步，只按官方表单填。

use chrono::Offset;

pub struct ManualActivity {
    pub name: String,
    /// 活动开始的本地时间（不带时区；时区另给，见 `time_zone()`）
    pub start_local: chrono::NaiveDateTime,
    pub distance_m: f64,
    pub duration_secs: u32,
    /// 佳明的运动类型键，跑步是 `running`（对应 activity_types.properties）
    pub type_key: String,
    pub description: String,
}

impl ManualActivity {
    /// 组装「新建活动」的请求体。
    ///
    /// 结构照两份验证过的实现来：`gccli`（Go）的 `CreateManualActivity`、
    /// `python-garminconnect` 的 `create_manual_activity`。它们都只给
    /// `activityTypeDTO.typeKey`，开始时间走 `summaryDTO.startTimeLocal` 的
    /// 本地时间字符串 —— 而不是时间戳。原来的写法（beginTimestamp + 平铺的
    /// distance/name）两边都没有，属于猜的，接口不会认。
    pub(crate) fn body(&self) -> serde_json::Value {
        serde_json::json!({
            "activityTypeDTO": { "typeKey": self.type_key },
            "accessControlRuleDTO": { "typeId": 2, "typeKey": "private" },
            "timeZoneUnitDTO": { "unitKey": time_zone() },
            "activityName": self.name,
            "metadataDTO": { "autoCalcCalories": true },
            "summaryDTO": {
                "startTimeLocal": self.start_local.format("%Y-%m-%dT%H:%M:%S%.3f").to_string(),
                "distance": self.distance_m,
                "duration": f64::from(self.duration_secs),
            },
        })
    }
}

/// 本机所在时区的 IANA 名字，佳明要的是 `Asia/Shanghai` 这种。
///
/// 优先级：环境变量 TZ → /etc/localtime 指向的 zoneinfo 路径 → 按当前
/// UTC 偏移凑一个合法的 Etc/GMT±N。最后那档只是为了别崩，正常情况下用不到。
pub fn time_zone() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        let tz = tz.trim().trim_start_matches(':');
        if !tz.is_empty() {
            return tz.to_string();
        }
    }
    if let Ok(link) = std::fs::read_link("/etc/localtime") {
        let s = link.to_string_lossy();
        if let Some(idx) = s.find("zoneinfo/") {
            let name = &s[idx + "zoneinfo/".len()..];
            if !name.is_empty() {
                return name.to_string();
            }
        }
    }
    let hours = chrono::Local::now().offset().fix().local_minus_utc() / 3600;
    if hours == 0 {
        "Etc/UTC".to_string()
    } else {
        // IANA 的 Etc/GMT 系列符号是反的：UTC+8 叫 Etc/GMT-8
        format!("Etc/GMT{}", -hours)
    }
}
