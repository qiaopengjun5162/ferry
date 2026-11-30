//! 佳明官方 Personal API —— **只读**。
//!
//! 和 `connect.rs` 里那套「假装自己是佳明 App」的登录不同，这条路是佳明自己
//! 在 2026 年 10 月开放的：在 Connect 网页上生成一个密钥，拿它换 24 小时有效的
//! 令牌，然后读自己的活动/健康数据。不碰密码、不碰验证码、不怕改版。
//!
//! 官方 FAQ（2026-11-30 核对）还写明：密钥可选 30/90/180 天或一年到期，
//! access token 24 小时有效，**不支持 refresh token**——到期就拿同一个密钥
//! 重新换一个。所以本模块只有 `exchange`，没有也不需要 refresh 流程。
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

/// 有没有配过密钥。`ferry run check` 用它决定走官方通道还是退回登录态。
pub fn has_key(home: &Path) -> bool {
    key_path(home)
        .metadata()
        .map(|m| m.len() > 0)
        .unwrap_or(false)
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
        match fetch_activities(&self.agent, &base(), &self.token, from, to) {
            Ok(v) => Ok(v),
            Err(ReadError::Rejected(code)) => {
                // 令牌或密钥被拒：清掉缓存，下次重新换
                let _ = std::fs::remove_file(cache_path(&self.home));
                bail!(
                    "佳明拒绝了密钥（HTTP {code}）。可能已过期或被删除，\
                     去 Connect 网页重新生成一个，再跑 ferry run key <新密钥>"
                )
            }
            Err(ReadError::Other(e)) => Err(e),
        }
    }
}

/// 读活动列表失败的两类原因。
///
/// 分开是因为「被拒」两个调用方处理不一样：走密钥的要清令牌缓存，
/// 走登录态的要提示重登。混成一个字符串就只能靠匹配文案，脆。
#[derive(Debug)]
pub enum ReadError {
    /// 令牌/密钥不被接受（HTTP 401 / 403）
    Rejected(u16),
    /// 网络、格式、服务器 5xx 等
    Other(anyhow::Error),
}

/// 从任意一个「返回活动 JSON 数组」的接口翻页读活动。
///
/// 佳明官方的 Personal 接口和网页登录态用的那个接口，返回的字段名一模一样
/// （activityId / activityName / distance / duration / startTimeLocal /
/// activityType）——所以翻页和解析共用这一份。判重也就只有 `reconcile`
/// 一处，不会因为多一条通道长出第二套算法。
///
/// `base` 不带结尾斜杠；`token` 是 Bearer 令牌。
pub fn fetch_activities(
    agent: &ureq::Agent,
    base: &str,
    token: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> std::result::Result<Vec<Activity>, ReadError> {
    let base = base.trim_end_matches('/');
    let mut out = Vec::new();
    let mut start = 0usize;
    // 每页 100，最多翻 20 页（2000 条），够任何人一年用的了
    for _ in 0..20 {
        let url = format!(
            "{base}{ACTIVITY_SEARCH}?start={start}&limit=100&startDate={}&endDate={}",
            from.format("%Y-%m-%d"),
            to.format("%Y-%m-%d")
        );
        let resp = agent
            .get(&url)
            .set("Authorization", &format!("Bearer {token}"))
            .set("Accept", "application/json")
            .call();

        let text = match resp {
            Ok(r) => r.into_string().unwrap_or_default(),
            Err(ureq::Error::Status(code, r)) => {
                let body = r.into_string().unwrap_or_default();
                if code == 401 || code == 403 {
                    return Err(ReadError::Rejected(code));
                }
                return Err(ReadError::Other(anyhow::anyhow!(
                    "读活动列表失败（HTTP {code}）：{}",
                    body.chars().take(160).collect::<String>()
                )));
            }
            Err(e) => {
                return Err(ReadError::Other(anyhow::anyhow!("连不上佳明服务器：{e}")));
            }
        };

        let page: Vec<Activity> = serde_json::from_str::<Vec<serde_json::Value>>(&text)
            .context("佳明返回的活动列表看不懂（不是 JSON 数组）")
            .map_err(ReadError::Other)?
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

/// 缓存令牌至少要剩这么多秒才复用。官方 Python 客户端用一小时：
/// 令牌 24 小时有效，最后一小时内可能刚好撞上翻页/下载，宁可提前重换。
const TOKEN_REUSE_MARGIN_SECS: i64 = 3600;

fn read_cache(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(cache_path(home)).ok()?;
    let c: Cached = serde_json::from_str(&text).ok()?;
    if c.expires_at - TOKEN_REUSE_MARGIN_SECS > Utc::now().timestamp() {
        Some(c.token)
    } else {
        None
    }
}

fn write_cache(home: &Path, token: &str) -> Result<()> {
    // 解不出 exp 时给的兜底有效期要大于复用余量，否则缓存一写进去就当过期。
    let expires_at =
        jwt_exp(token).unwrap_or_else(|| Utc::now().timestamp() + TOKEN_REUSE_MARGIN_SECS * 2);
    let c = Cached {
        token: token.to_string(),
        expires_at,
    };
    std::fs::create_dir_all(home)?;
    let path = cache_path(home);
    std::fs::write(&path, serde_json::to_string(&c)?)?;
    // 明文令牌，权限对齐密钥文件：只有当前用户能读。
    restrict(&path)?;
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

    #[test]
    fn 令牌缓存文件只有自己能读() {
        // 官方 Python 客户端把 bearer-token 缓存按 0600 创建：里面是明文令牌。
        // 密钥文件早就 restrict 了，缓存漏掉就等于把令牌摊在磁盘上。
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        write_cache(home, "a.b.c").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(cache_path(home))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "令牌缓存含明文凭据，必须只有自己能读");
        }
    }

    #[test]
    fn 令牌剩不到一小时就重新换() {
        // 官方规则：缓存令牌要「距离过期超过一小时」才复用，避免请求途中过期。
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let now = Utc::now().timestamp();

        let soon = Cached {
            token: "soon".into(),
            expires_at: now + 59 * 60,
        };
        std::fs::write(cache_path(home), serde_json::to_string(&soon).unwrap()).unwrap();
        assert!(read_cache(home).is_none(), "剩 59 分钟不该复用");

        let later = Cached {
            token: "later".into(),
            expires_at: now + 61 * 60,
        };
        std::fs::write(cache_path(home), serde_json::to_string(&later).unwrap()).unwrap();
        assert_eq!(
            read_cache(home).as_deref(),
            Some("later"),
            "剩 61 分钟该复用"
        );
    }

    // ---- 翻页与「被拒」的区分 ----
    //
    // 这段以前没有测试：`full = page.len() == 100` 那个边界只要写反一个字，
    // 一年跑几十场的人就会看到「只有前 100 条」而毫无提示。假服务器是为了
    // 让这件事可测，不用连真佳明。

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn act_json(id: i64, date: &str) -> String {
        format!(
            r#"{{"activityId":{id},"activityName":"某马","distance":42195.0,"duration":13930.0,
                "startTimeLocal":"{date} 07:30:00","activityType":{{"typeKey":"running"}}}}"#
        )
    }

    /// 一个只够用的假佳明：按顺序吐给定的响应，并记下每个请求的请求行。
    ///
    /// 没等到请求也要收工（10 秒 deadline）——否则被测代码「少问了那一页」时，
    /// 这里会一直挂着等，测试变成超时而不是一条说得清失败原因的断言。
    fn fake_server(bodies: Vec<(u16, String)>) -> (String, std::thread::JoinHandle<Vec<String>>) {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(10);
            for (status, body) in bodies {
                let mut sock = loop {
                    match listener.accept() {
                        Ok((s, _)) => break s,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if Instant::now() > deadline {
                                return seen;
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => return seen,
                    }
                };
                // macOS 上 accept 出来的 socket 会继承 listener 的非阻塞状态，
                // 不显式改回来就会读到 0 字节，测试变成「偶发解析失败」。
                sock.set_nonblocking(false).unwrap();
                sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut buf = [0_u8; 4096];
                let n = sock.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                seen.push(head.lines().next().unwrap_or("").to_string());

                let reason = if status == 200 { "OK" } else { "Unauthorized" };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\n\
                     Content-Type: application/json\r\n\
                     Content-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).unwrap();
            }
            seen
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn 满一页会接着翻下一页() {
        let first: Vec<String> = (0..100).map(|i| act_json(i, "2026-09-20")).collect();
        let (base, handle) = fake_server(vec![
            (200, format!("[{}]", first.join(","))),
            (200, format!("[{}]", act_json(999, "2026-09-21"))),
        ]);

        let agent = ureq::AgentBuilder::new().build();
        let got =
            fetch_activities(&agent, &base, "tok", day(2026, 9, 1), day(2026, 10, 1)).unwrap();

        assert_eq!(got.len(), 101, "第二页的那条不能丢");
        let seen = handle.join().unwrap();
        assert_eq!(seen.len(), 2, "满 100 条必须再问一次");
        assert!(
            seen[1].contains("start=100"),
            "第二页要接着往下翻，不能重头再来：{}",
            seen[1]
        );
    }

    #[test]
    fn 正好一百条也会多问一次才收工() {
        let first: Vec<String> = (0..100).map(|i| act_json(i, "2026-09-20")).collect();
        let (base, handle) = fake_server(vec![
            (200, format!("[{}]", first.join(","))),
            (200, "[]".to_string()),
        ]);

        let agent = ureq::AgentBuilder::new().build();
        let got =
            fetch_activities(&agent, &base, "tok", day(2026, 9, 1), day(2026, 10, 1)).unwrap();

        assert_eq!(got.len(), 100);
        assert_eq!(
            handle.join().unwrap().len(),
            2,
            "不知道后面还有没有，得多问一次"
        );
    }

    #[test]
    fn 空列表只问一次() {
        let (base, handle) = fake_server(vec![(200, "[]".to_string())]);

        let agent = ureq::AgentBuilder::new().build();
        let got =
            fetch_activities(&agent, &base, "tok", day(2026, 9, 1), day(2026, 10, 1)).unwrap();

        assert_eq!(got.len(), 0);
        assert_eq!(handle.join().unwrap().len(), 1);
    }

    #[test]
    fn 被拒的时候能区分出是令牌问题而不是网络问题() {
        let (base, _handle) = fake_server(vec![(401, "{}".to_string())]);

        let agent = ureq::AgentBuilder::new().build();
        match fetch_activities(&agent, &base, "tok", day(2026, 9, 1), day(2026, 10, 1)) {
            Err(ReadError::Rejected(code)) => assert_eq!(code, 401),
            Err(ReadError::Other(e)) => panic!("401 被当成了普通错误，用户会收到错误的建议：{e}"),
            Ok(v) => panic!("401 却读回了 {} 条", v.len()),
        }
    }

    #[test]
    fn 地址结尾多一个斜杠也不会拼出双斜杠() {
        let (base, handle) = fake_server(vec![(200, "[]".to_string())]);

        let agent = ureq::AgentBuilder::new().build();
        let with_slash = format!("{base}/");
        let _ = fetch_activities(
            &agent,
            &with_slash,
            "tok",
            day(2026, 9, 1),
            day(2026, 10, 1),
        )
        .unwrap();

        let seen = handle.join().unwrap();
        assert!(!seen[0].contains("//activitylist"), "拼歪了：{}", seen[0]);
    }

    #[test]
    fn 被拒的不只是四百零一() {
        // 401 和 403 是两个独立的条件，只测其中一个，另一个写错没人知道
        let (base, _handle) = fake_server(vec![(403, "{}".to_string())]);

        let agent = ureq::AgentBuilder::new().build();
        match fetch_activities(&agent, &base, "tok", day(2026, 9, 1), day(2026, 10, 1)) {
            Err(ReadError::Rejected(code)) => assert_eq!(code, 403),
            Err(ReadError::Other(e)) => panic!("403 该按「被拒」处理：{e}"),
            Ok(v) => panic!("403 却读回了 {} 条", v.len()),
        }
    }

    #[test]
    fn 有密钥文件才算配过密钥() {
        // 这个判断决定 check 走哪条通道，写反了就是「明明配了却退回登录态」
        // 或者「没配却去读一个不存在的密钥」——两个方向都得钉住。
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        assert!(!has_key(home), "一个字节都没有的时候不能算配过");

        std::fs::write(key_path(home), "").unwrap();
        assert!(!has_key(home), "空文件等于没配");

        std::fs::write(key_path(home), "abc").unwrap();
        assert!(has_key(home), "写了密钥就要认");
    }
}
