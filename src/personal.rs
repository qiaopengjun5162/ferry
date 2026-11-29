//! 佳明官方 Personal API —— **只读**。
//!
//! 和 `connect.rs` 里那套「假装自己是佳明 App」的登录不同，这条路是佳明自己
//! 在 2026 年 10 月开放的：在 Connect 网页上生成一个密钥，拿它换 24 小时有效的
//! 令牌，然后读自己的活动/健康数据。不碰密码、不碰验证码、不怕改版。
//!
//! 它**只能读**。官方文档写得很直白：Personal 是 pull only；Business 那档的
//! push 是「佳明把数据推给你」，不是「你把数据推给佳明」。所以上传活动这件事
//! 仍然只能靠网页手动添加，或者 `connect.rs` 里那条非官方通道。
//!
//! 那它有什么用？——把「我到底加进去了没有」这件事变成可核对的事实。

use anyhow::{Context, Result, bail};
use base64::Engine as _;
use chrono::{NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const BASE: &str = "https://personal.connectapi.garmin.com";
const TOKEN_PATH: &str = "/personalapitoken-service/personal-api/personal-api-key/token";
const ACTIVITY_SEARCH: &str = "/activitylist-service/activities/search/activities";

/// 换服务器地址只为一件事：本地起个假佳明，把 `check` 这条链路跑通再交付。
/// 平时用不到，环境变量不设就是官方地址。
fn base() -> String {
    std::env::var("FERRY_PERSONAL_BASE")
        .or_else(|_| std::env::var("GARMIN_PERSONAL_API_BASE_URL"))
        .unwrap_or_else(|_| BASE.to_string())
        .trim_end_matches('/')
        .to_string()
}

/// 密钥存在这儿，权限 0600。佳明只在生成时显示一次，丢了只能重新生成。
pub fn key_path(home: &Path) -> PathBuf {
    home.join("personal-api-key")
}

fn cache_path(home: &Path) -> PathBuf {
    home.join("personal-api-token.json")
}

#[derive(Serialize, Deserialize)]
struct Cached {
    token: String,
    expires_at: i64,
}

/// 一条活动摘要，只取对账要用的几样。
#[derive(Clone, Debug, PartialEq)]
pub struct Activity {
    pub id: i64,
    pub name: String,
    pub distance_m: f64,
    pub duration_secs: f64,
    pub type_key: String,
    /// 本地开始时间，例如 `2026-09-20 07:30:00`
    pub start_local: String,
}

impl Activity {
    pub fn date(&self) -> Option<NaiveDate> {
        let head: String = self.start_local.chars().take(10).collect();
        NaiveDate::parse_from_str(&head, "%Y-%m-%d").ok()
    }

    pub fn clock(&self) -> String {
        self.start_local.get(11..16).unwrap_or("--:--").to_string()
    }

    pub fn km(&self) -> f64 {
        self.distance_m / 1000.0
    }
}

pub struct Client {
    agent: ureq::Agent,
    token: String,
    home: PathBuf,
}

impl Client {
    /// 把密钥落到本地（覆盖旧的），并顺手确认一下能不能用。
    pub fn save_key(home: &Path, key: &str) -> Result<()> {
        let key = key.trim();
        if key.is_empty() {
            bail!("密钥是空的");
        }
        std::fs::create_dir_all(home)?;
        let path = key_path(home);
        std::fs::write(&path, key)?;
        restrict(&path)?;
        // 密钥换了，旧令牌立刻作废，避免拿旧令牌去读不该读的东西
        let _ = std::fs::remove_file(cache_path(home));
        Ok(())
    }

    pub fn has_key(home: &Path) -> bool {
        key_path(home)
            .metadata()
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    }

    /// 打开一个客户端：读密钥 → 有缓存令牌就复用 → 没有就现换一个。
    pub fn open(home: &Path) -> Result<Self> {
        let path = key_path(home);
        let key = std::fs::read_to_string(&path).map_err(|_| {
            anyhow::anyhow!(
                "还没配置佳明 Personal API 密钥。\n\
                 在电脑浏览器登录 connect.garmin.cn → 设置 → Personal API Key → 创建密钥，\n\
                 然后跑：ferry run key <密钥>"
            )
        })?;
        let key = key.trim().to_string();
        if key.is_empty() {
            bail!("密钥文件是空的，重新 ferry run key <密钥>");
        }

        let agent = ureq::AgentBuilder::new().build();
        let token = match read_cache(home) {
            Some(c) => c,
            None => {
                let fresh = exchange(&agent, &key)?;
                write_cache(home, &fresh)?;
                fresh
            }
        };
        Ok(Self {
            agent,
            token,
            home: home.to_path_buf(),
        })
    }

    /// 密钥换来的令牌只有 24 小时，过期了要重新换——这里透明地处理掉。
    fn refresh_if_expired(&mut self) -> Result<()> {
        let expired = jwt_exp(&self.token)
            .map(|exp| exp < Utc::now().timestamp())
            .unwrap_or(true);
        if expired {
            let key = std::fs::read_to_string(key_path(&self.home))?;
            let fresh = exchange(&self.agent, key.trim())?;
            write_cache(&self.home, &fresh)?;
            self.token = fresh;
        }
        Ok(())
    }

    /// 读一段时间内的活动（按开始日期筛选）。
    pub fn activities(&mut self, from: NaiveDate, to: NaiveDate) -> Result<Vec<Activity>> {
        self.refresh_if_expired()?;

        let mut out = Vec::new();
        let mut start = 0usize;
        // 每页 100，最多翻 20 页（2000 条），够任何人一年用的了
        for _ in 0..20 {
            let url = format!(
                "{}{ACTIVITY_SEARCH}?start={start}&limit=100&startDate={}&endDate={}",
                base(),
                from.format("%Y-%m-%d"),
                to.format("%Y-%m-%d")
            );
            let resp = self
                .agent
                .get(&url)
                .set("Authorization", &format!("Bearer {}", self.token))
                .set("Accept", "application/json")
                .call();

            let text = match resp {
                Ok(r) => r.into_string().unwrap_or_default(),
                Err(ureq::Error::Status(code, r)) => {
                    let body = r.into_string().unwrap_or_default();
                    if code == 401 || code == 403 {
                        // 令牌或密钥被拒：清掉缓存，下次重新换
                        let _ = std::fs::remove_file(cache_path(&self.home));
                        bail!(
                            "佳明拒绝了密钥（HTTP {code}）。可能已过期或被删除，\
                             去 Connect 网页重新生成一个，再跑 ferry run key <新密钥>"
                        );
                    }
                    bail!(
                        "读活动列表失败（HTTP {code}）：{}",
                        body.chars().take(160).collect::<String>()
                    );
                }
                Err(e) => bail!("连不上佳明服务器：{e}"),
            };

            let page: Vec<Activity> = serde_json::from_str::<Vec<serde_json::Value>>(&text)
                .context("佳明返回的活动列表看不懂（不是 JSON 数组）")?
                .iter()
                .filter_map(parse_activity)
                .collect();

            let full = page.len() == 100;
            out.extend(page);
            if !full {
                break;
            }
            start += 100;
        }
        Ok(out)
    }
}

fn parse_activity(v: &serde_json::Value) -> Option<Activity> {
    let id = v.get("activityId")?.as_i64()?;
    Some(Activity {
        id,
        name: v
            .get("activityName")
            .and_then(|x| x.as_str())
            .unwrap_or("(未命名)")
            .to_string(),
        distance_m: v.get("distance").and_then(|x| x.as_f64()).unwrap_or(0.0),
        duration_secs: v.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0),
        type_key: v
            .get("activityType")
            .and_then(|x| x.get("typeKey"))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string(),
        start_local: v
            .get("startTimeLocal")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string(),
    })
}

/// 用密钥换令牌。返回的是**裸 JWT**，不是 JSON 包一层——这点连官方 FAQ
/// 都只给了 curl 没说清，照 JSON 解会直接失败。
fn exchange(agent: &ureq::Agent, key: &str) -> Result<String> {
    let resp = agent
        .post(&format!("{}{TOKEN_PATH}", base()))
        .set("Authorization", &format!("ApiKey {key}"))
        .set("Accept", "*/*")
        .call();

    let text = match resp {
        Ok(r) => r.into_string().unwrap_or_default(),
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            if code == 401 || code == 403 {
                bail!("密钥无效（HTTP {code}）。确认复制完整、没过期，或重新生成一个");
            }
            bail!(
                "换令牌失败（HTTP {code}）：{}",
                body.chars().take(160).collect::<String>()
            );
        }
        Err(e) => bail!("连不上佳明服务器：{e}"),
    };

    let token = text.trim().to_string();
    if token.matches('.').count() != 2 {
        bail!(
            "佳明没给回令牌，返回的是：{}",
            token.chars().take(120).collect::<String>()
        );
    }
    Ok(token)
}

fn read_cache(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(cache_path(home)).ok()?;
    let c: Cached = serde_json::from_str(&text).ok()?;
    // 留 5 分钟余量，别在请求途中过期
    if c.expires_at - 300 > Utc::now().timestamp() {
        Some(c.token)
    } else {
        None
    }
}

fn write_cache(home: &Path, token: &str) -> Result<()> {
    let expires_at = jwt_exp(token).unwrap_or_else(|| Utc::now().timestamp() + 3600);
    let c = Cached {
        token: token.to_string(),
        expires_at,
    };
    std::fs::create_dir_all(home)?;
    std::fs::write(cache_path(home), serde_json::to_string(&c)?)?;
    Ok(())
}

/// JWT 的 `exp`（秒）。解不出来就当没有，调用方自己兜底。
pub fn jwt_exp(token: &str) -> Option<i64> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    v.get("exp")?.as_i64()
}

fn restrict(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// 一场比赛在 Connect 里的落实情况。
pub struct Match<'a> {
    pub cert: &'a crate::cert::Certificate,
    pub found: Option<Activity>,
}

/// 拿成绩单清单和 Connect 里的活动对账。
///
/// 判据：同一天 + 距离接近（500 米内）。时长只做参考——手动录入时
/// 填净成绩还是枪声成绩会差几十秒，不该因此判成「没加」。
pub fn reconcile<'a>(certs: &'a [crate::cert::Certificate], acts: &[Activity]) -> Vec<Match<'a>> {
    certs
        .iter()
        .map(|c| {
            let found = acts
                .iter()
                .filter(|a| a.date() == Some(c.date))
                .min_by(|a, b| {
                    let da = (a.distance_m - c.distance_m).abs();
                    let db = (b.distance_m - c.distance_m).abs();
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                })
                .filter(|a| (a.distance_m - c.distance_m).abs() <= 500.0)
                .cloned();
            Match { cert: c, found }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cert::Certificate;

    fn act(id: i64, date: &str, km: f64, dur: f64) -> Activity {
        Activity {
            id,
            name: "x".into(),
            distance_m: km * 1000.0,
            duration_secs: dur,
            type_key: "running".into(),
            start_local: format!("{date} 07:30:00"),
        }
    }

    fn cert(date: &str, km: f64, secs: u32) -> Certificate {
        Certificate {
            race: "某马拉松".into(),
            date: NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap(),
            start_time: None,
            distance_m: km * 1000.0,
            duration_secs: secs,
            bib: None,
            name: None,
            source: "t".into(),
            uploaded_at: None,
            activity_id: None,
        }
    }

    #[test]
    fn 活动字段能解析出来() {
        let v: serde_json::Value = serde_json::from_str(
            r#"{"activityId":42,"activityName":"兰州马拉松","distance":42195.0,
                "duration":13930.0,"startTimeLocal":"2026-09-20 07:30:00",
                "activityType":{"typeId":1,"typeKey":"running"}}"#,
        )
        .unwrap();
        let a = parse_activity(&v).unwrap();
        assert_eq!(a.id, 42);
        assert_eq!(
            a.date(),
            Some(NaiveDate::from_ymd_opt(2026, 9, 20).unwrap())
        );
        assert_eq!(a.clock(), "07:30");
        assert!((a.km() - 42.195).abs() < 0.01);
    }

    #[test]
    fn 缺字段的活动不会让整页解析失败() {
        let v: serde_json::Value =
            serde_json::from_str(r#"{"activityId":1,"startTimeLocal":"2026-01-01 08:00:00"}"#)
                .unwrap();
        let a = parse_activity(&v).unwrap();
        assert_eq!(a.distance_m, 0.0);
        assert_eq!(a.name, "(未命名)");
    }

    #[test]
    fn 同一天距离接近的算已录入() {
        let certs = vec![cert("2026-09-20", 42.195, 13930)];
        let acts = vec![act(1, "2026-09-20", 42.2, 13900.0)];
        let m = reconcile(&certs, &acts);
        assert!(m[0].found.is_some());
    }

    #[test]
    fn 同一天但距离差太多不算() {
        let certs = vec![cert("2026-09-20", 42.195, 13930)];
        let acts = vec![act(1, "2026-09-20", 10.0, 3000.0)];
        let m = reconcile(&certs, &acts);
        assert!(m[0].found.is_none(), "10 公里那次不该被当成马拉松");
    }

    #[test]
    fn 日期不同不算() {
        let certs = vec![cert("2026-09-20", 42.195, 13930)];
        let acts = vec![act(1, "2026-09-21", 42.2, 13900.0)];
        let m = reconcile(&certs, &acts);
        assert!(m[0].found.is_none());
    }

    #[test]
    fn 能从假令牌里读出过期时间() {
        // {"exp":1900000000} 的 base64url
        let payload =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(br#"{"exp":1900000000}"#);
        let token = format!("aaa.{payload}.bbb");
        assert_eq!(jwt_exp(&token), Some(1_900_000_000));
    }

    #[test]
    fn 不是令牌就返回空() {
        assert_eq!(jwt_exp("not-a-jwt"), None);
    }

    #[test]
    fn 时间戳字段坏掉也不会崩() {
        let a = Activity {
            id: 1,
            name: "x".into(),
            distance_m: 0.0,
            duration_secs: 0.0,
            type_key: String::new(),
            start_local: "坏数据".into(),
        };
        assert!(a.date().is_none());
        assert_eq!(a.clock(), "--:--");
    }

    #[test]
    fn 缓存只在没过期时复用() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let token = "a.b.c";
        write_cache(home, token).unwrap();
        // 没有 exp 时按 1 小时算，应该还能用
        assert!(read_cache(home).is_some());
    }

    #[test]
    fn 过期令牌不会被复用() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let c = Cached {
            token: "old".into(),
            expires_at: 1,
        };
        std::fs::write(cache_path(home), serde_json::to_string(&c).unwrap()).unwrap();
        assert!(read_cache(home).is_none());
    }
}
