//! Garmin Connect 直传。
//!
//! 官方开发者平台只给「读」（Personal 是 pull only，Business 是 Garmin 推给你），
//! 没有任何一条公开接口能把活动写进用户账号。所以这里走的是佳明 App 自己用的
//! 登录流程：账号密码 → 服务票据 → OAuth1 → OAuth2，然后拿 Bearer 调上传接口。
//!
//! 这是非官方通道。它不会碰你账号里的数据以外的东西，但佳明随时可能改流程，
//! 所以出错时一律给出「改用网页导入」的退路，而不是让人卡在报错里。

use anyhow::{Context, Result};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use std::path::{Path, PathBuf};

const CLIENT_ID: &str = "GCM_ANDROID_DARK";
/// 佳明 App 内置的 OAuth1 凭据。这是公开值——garth、gccli、python-garminconnect
/// 都把它嵌在源码里。以前这里是去 garth 的 S3 桶现拉，那是个第三方依赖，
/// 桶哪天没了登录就整个断掉，所以改成自带。
const CONSUMER_KEY: &str = "fc3e99d2-118c-44b8-8ae3-03370dde24c0";
const CONSUMER_SECRET: &str = "E08WAR897WEy2knn7aFBrvegVAf0AFdWBBF";
const SSO_UA: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_7 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148";
const APP_UA: &str = "com.garmin.android.apps.connectmobile";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Region {
    Cn,
    Global,
}

impl Region {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cn" | "china" | "中国" | "国区" => Some(Self::Cn),
            "global" | "com" | "国际" => Some(Self::Global),
            _ => None,
        }
    }

    fn domain(self) -> &'static str {
        match self {
            Self::Cn => "garmin.cn",
            Self::Global => "garmin.com",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Cn => "佳明中国区",
            Self::Global => "佳明国际区",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Tokens {
    pub region: String,
    pub access_token: String,
    /// 刷新令牌。DI 那条路会给；老路不给。现在还没用上，先存着。
    #[serde(default)]
    pub refresh_token: Option<String>,
    pub expires_at: i64,
    pub display_name: String,
    pub consumer_key: String,
    pub consumer_secret: String,
}

pub struct UploadOutcome {
    /// 佳明明确说「进去了」的
    pub ok: usize,
    /// 佳明收下了、但还在后台处理的（202，成功/失败两个列表都是空的）
    pub accepted: usize,
    pub skipped: usize,
    pub failed: Vec<(String, String)>,
}

impl UploadOutcome {
    fn new() -> Self {
        Self {
            ok: 0,
            accepted: 0,
            skipped: 0,
            failed: Vec::new(),
        }
    }
}

/// 传完之后回活动列表里查到的那几条。
///
/// 「佳明回 202」只代表收下了，不代表账号里真有一条。所以这里给出的是
/// 硬证据：第几场活动、对上了哪个活动编号。
#[derive(Debug, Default)]
pub struct ConfirmResult {
    /// (第几场, 佳明活动编号)
    pub hits: Vec<(usize, i64)>,
    /// 没查到的第几场
    pub missing: Vec<usize>,
}

pub struct Client {
    tokens: Tokens,
    region: Region,
    agent: ureq::Agent,
    path: PathBuf,
}

/// 该不该用 refresh token 续期。
///
/// `expires_at == 0` 表示佳明没给期限——这时候不折腾，硬续反而可能把
/// 本来能用的令牌弄坏。剩余时间不足 60 秒就续，别在请求途中过期。
fn needs_refresh(expires_at: i64, now: i64) -> bool {
    expires_at > 0 && expires_at - 60 <= now
}

/// 把令牌写到本地，顺手把权限收到 0600——里面是能读写账号的凭据。
fn persist(path: &Path, tokens: &Tokens) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(tokens)?)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

impl Client {
    pub fn token_path(home: &Path) -> PathBuf {
        home.join("connect.json")
    }
    /// 读取已保存的登录态；没有就提示去登录。
    ///
    /// 快过期了就先用 refresh token 续一次——access token 只有一天，
    /// 「登录一次以后不用再登」要成立，全靠这里。
    pub fn load(home: &Path) -> Result<Self> {
        let path = Self::token_path(home);
        // 先判在不在，再读。直接 read_to_string 会让「没登录」这句人话后面
        // 拖一条 `No such file or directory (os error 2)`，对用户全是噪音。
        if !path.exists() {
            anyhow::bail!("还没登录佳明账号。先跑一次：ferry run login");
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("登录态文件读不了：{}", path.display()))?;
        let mut tokens: Tokens =
            serde_json::from_str(&text).context("登录态文件损坏，重新 ferry run login")?;
        let region = Region::parse(&tokens.region).unwrap_or(Region::Cn);
        let agent = ureq::AgentBuilder::new().build();

        let now = chrono::Utc::now().timestamp();
        // 留 60 秒余量：别在请求途中过期
        if needs_refresh(tokens.expires_at, now) {
            let refresh = tokens
                .refresh_token
                .clone()
                .filter(|s| !s.trim().is_empty())
                .context(
                    "佳明登录已过期（这次登录没拿到可续期的令牌），重跑一次 ferry run login",
                )?;
            let (access, new_refresh, expires_in) =
                refresh_access(&agent, region.domain(), refresh.trim()).map_err(|e| {
                    anyhow::anyhow!(
                        "佳明登录已过期，自动续期也没成（{e}）。重跑一次 ferry run login 就好"
                    )
                })?;
            tokens.access_token = access;
            if let Some(r) = new_refresh {
                tokens.refresh_token = Some(r);
            }
            tokens.expires_at = if expires_in > 0 { now + expires_in } else { 0 };
            persist(&path, &tokens)?;
        }

        Ok(Self {
            tokens,
            region,
            agent,
            path,
        })
    }

    /// 走佳明 App 的登录流程，成功后把 token 存在本地。
    ///
    /// `password` 给了就直接用（脚本、测试），没给就走终端隐藏输入。
    pub fn login(
        home: &Path,
        user: Option<String>,
        region: Option<String>,
        password: Option<String>,
    ) -> Result<Self> {
        let region = match region.as_deref().map(Region::parse) {
            Some(Some(r)) => r,
            Some(None) => anyhow::bail!("区域只能是 cn（国区）或 global（国际区）"),
            None => Region::Cn,
        };

        let email = match user {
            Some(u) => u,
            None => prompt_line("佳明账号（邮箱）: ")?,
        };
        if email.trim().is_empty() {
            anyhow::bail!("账号不能为空");
        }
        let password = match password {
            Some(p) => p,
            None => {
                rpassword::prompt_password("佳明密码（输入时不显示）: ").context("读取密码失败")?
            }
        };
        if password.is_empty() {
            anyhow::bail!("密码不能为空");
        }

        let agent = ureq::AgentBuilder::new().build();
        let domain = region.domain();
        let service = format!("https://mobile.integration.{domain}/gcm/android");
        let login_params = [
            ("clientId".to_string(), CLIENT_ID.to_string()),
            ("locale".to_string(), "en-US".to_string()),
            ("service".to_string(), service.clone()),
        ];

        // 1. 先拿一个会话 cookie
        let signin = format!("https://sso.{domain}/mobile/sso/en/sign-in?clientId={CLIENT_ID}");
        let mut jar = CookieJar::default();
        let resp = agent
            .get(&signin)
            .set("User-Agent", SSO_UA)
            .set("Accept", "text/html,application/xhtml+xml")
            .call();
        if let Ok(r) = &resp {
            jar.absorb(r);
        }

        // 2. 提交账号密码
        let mut url = format!("https://sso.{domain}/mobile/api/login");
        url.push('?');
        url.push_str(&form_encode(&login_params));
        let r = agent
            .post(&url)
            .set("User-Agent", SSO_UA)
            .set("Cookie", &jar.header())
            .set("Accept", "application/json")
            .send_json(serde_json::json!({
                "username": email.trim(),
                "password": password,
                "rememberMe": false,
                "captchaToken": "",
            }));

        // 密码错了、账号被锁，佳明也都回 HTTP 401 + 一段 JSON 说明原因。
        // 所以这里不能按「状态码不是 200 就当网络问题」处理——那会让人对着
        // 一个输错的密码去查网络。先把 body 读出来，按 responseStatus 说话。
        let resp = match r {
            Ok(resp) => resp,
            Err(ureq::Error::Status(_, resp)) => resp,
            Err(e) => anyhow::bail!("登录请求发不出去（网络或代理问题）：{}", describe(e)),
        };
        let body: serde_json::Value = resp
            .into_json()
            .context("佳明返回的内容看不懂（可能被网关拦了）")?;
        let status_type = body
            .pointer("/responseStatus/type")
            .and_then(|v| v.as_str())
            .unwrap_or("UNKNOWN");

        let ticket = match status_type {
            "SUCCESSFUL" => body
                .get("serviceTicketId")
                .and_then(|v| v.as_str())
                .context("佳明没返回服务票据")?
                .to_string(),
            "MFA_REQUIRED" => {
                let method = body
                    .pointer("/customerMfaInfo/mfaLastMethodUsed")
                    .and_then(|v| v.as_str())
                    .unwrap_or("email");
                println!("佳明要求二次验证（验证码会发到{method}）。");
                let code = prompt_line("验证码: ")?;
                let mut mfa_url = format!("https://sso.{domain}/mobile/api/mfa/verifyCode");
                mfa_url.push('?');
                mfa_url.push_str(&form_encode(&login_params));
                let r = agent
                    .post(&mfa_url)
                    .set("User-Agent", SSO_UA)
                    .set("Cookie", &jar.header())
                    .set("Accept", "application/json")
                    .send_json(serde_json::json!({
                        "mfaMethod": method,
                        "mfaVerificationCode": code.trim(),
                        "rememberMyBrowser": false,
                        "reconsentList": [],
                        "mfaSetup": false,
                    }));
                let body = read_json(r)?;
                body.get("serviceTicketId")
                    .and_then(|v| v.as_str())
                    .context("二次验证没通过，检查验证码后重试")?
                    .to_string()
            }
            other => {
                let msg = body
                    .pointer("/responseStatus/message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let plain = match other {
                    // 国区和国际版是两套 SSO。账号密码都对却报这句，十次里有几次
                    // 是选错了区，而不是真的输错。用户不该知道这件事，所以直接把
                    // 下一条命令写出来。
                    "INVALID_USERNAME_PASSWORD" => format!(
                        "账号或密码不对。如果这是国际版账号（不是 connect.garmin.cn 那个），\n\
                         加一句再试一次：ferry run login --region {}",
                        match region {
                            Region::Cn => "global",
                            Region::Global => "cn",
                        }
                    ),
                    "TOO_MANY_FAILED_LOGIN_ATTEMPTS" => {
                        "密码错太多次，账号被暂时锁了，等一会儿或去网页登录解一下".to_string()
                    }
                    "ACCOUNT_LOCKED" => "账号被锁了，先去 connect.garmin.cn 网页解锁".to_string(),
                    "CAPTCHA_REQUIRED" => {
                        "佳明要图形验证码，这一步命令行过不去，先在网页登录一次".to_string()
                    }
                    _ => "登录没通过".to_string(),
                };
                anyhow::bail!("{plain}（佳明返回 {other} {msg}）");
            }
        };

        // 3+4. 用票据换 Bearer token。
        //
        // 佳明 App 现在走的是 DI 直换（diauth 域 + Basic 认证），老的
        // 「OAuth1 预授权 → OAuth2」那条路还留着当退路：先 DI，不行再退。
        // 注意票据是一次性的，先试的那条一旦用掉，后试的失败是正常的。
        let consumer = (CONSUMER_KEY.to_string(), CONSUMER_SECRET.to_string());
        let login_url = service;
        let (access, refresh, expires_in) = exchange_ticket(
            &agent,
            domain,
            &ticket,
            &login_url,
            &consumer,
            &jar.header(),
        )?;

        let tokens = Tokens {
            region: match region {
                Region::Cn => "cn".into(),
                Region::Global => "global".into(),
            },
            access_token: access,
            refresh_token: refresh,
            expires_at: if expires_in > 0 {
                chrono::Utc::now().timestamp() + expires_in
            } else {
                0
            },
            display_name: email.trim().to_string(),
            consumer_key: consumer.0,
            consumer_secret: consumer.1,
        };
        let path = Self::token_path(home);
        persist(&path, &tokens)?;

        Ok(Self {
            tokens,
            region,
            agent,
            path,
        })
    }

    pub fn region_label(&self) -> &'static str {
        self.region.label()
    }

    pub fn display_name(&self) -> &str {
        &self.tokens.display_name
    }

    pub fn base_url(&self) -> String {
        format!("https://connect.{}/modern/activities", self.region.domain())
    }

    /// 逐个上传活动文件。返回成功 / 已存在 / 失败三档，不因为一个失败就中断。
    pub fn upload_files(
        &self,
        files: &[PathBuf],
        on_progress: &mut dyn FnMut(usize, usize, &str),
    ) -> Result<UploadOutcome> {
        let mut out = UploadOutcome::new();
        for (idx, file) in files.iter().enumerate() {
            let name = file
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("activity")
                .to_string();
            on_progress(idx + 1, files.len(), &name);
            let bytes = match std::fs::read(file) {
                Ok(b) => b,
                Err(e) => {
                    out.failed.push((name, format!("读不了文件: {e}")));
                    continue;
                }
            };
            match self.upload_bytes(&name, &bytes) {
                Ok(UploadResult::Ok) => out.ok += 1,
                Ok(UploadResult::Accepted) => out.accepted += 1,
                Ok(UploadResult::Duplicate) => out.skipped += 1,
                Ok(UploadResult::Unknown(why)) => out
                    .failed
                    .push((name, format!("没看懂佳明的回复（{why}）；去网页确认一下"))),
                Err(e) => out.failed.push((name, format!("{e}"))),
            }
        }
        Ok(out)
    }

    fn upload_bytes(&self, name: &str, bytes: &[u8]) -> Result<UploadResult> {
        let boundary = format!(
            "----ferry{:x}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        );
        let mut body = Vec::with_capacity(bytes.len() + 512);
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        // 上传服务的历史路径有几套，按 2026-11-30 实测的顺序排：
        // connectapi 的 `/upload-service/upload/.tcx` 和 `/upload-service/upload` 都收，
        // 老的 `connect.<domain>/upload-service/upload` 现在是 404（网页站不吃这条）。
        let domain = self.region.domain();
        let urls = match std::env::var("FERRY_CONNECT_BASE") {
            Ok(b) if !b.trim().is_empty() => {
                vec![format!(
                    "{}/upload-service/upload/.tcx",
                    b.trim().trim_end_matches('/')
                )]
            }
            _ => vec![
                format!("https://connectapi.{domain}/upload-service/upload/.tcx"),
                format!("https://connectapi.{domain}/upload-service/upload"),
                format!("https://connect.{domain}/upload-service/upload"),
            ],
        };
        let mut last_err = String::new();
        for url in urls {
            let r = self
                .agent
                .post(&url)
                .set("User-Agent", APP_UA)
                .set(
                    "Authorization",
                    &format!("Bearer {}", self.tokens.access_token),
                )
                .set(
                    "Content-Type",
                    &format!("multipart/form-data; boundary={boundary}"),
                )
                .send_bytes(&body);
            match r {
                Ok(resp) => {
                    let status = resp.status();
                    return Ok(classify(status, &resp.into_string().unwrap_or_default()));
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let text = resp.into_string().unwrap_or_default();
                    if code == 401 || code == 403 {
                        anyhow::bail!("上传被拒（{code}）：登录态失效了，重跑 ferry run login");
                    }
                    if code == 404 {
                        last_err = format!("{code} {text}");
                        continue; // 换下一个路径
                    }
                    return Ok(classify(code, &text));
                }
                Err(e) => last_err = describe(e),
            }
        }
        anyhow::bail!("上传接口不可用：{last_err}")
    }

    /// 登录态存哪儿，供提示用。
    pub fn token_file(&self) -> &Path {
        &self.path
    }

    /// 用登录态读活动列表。
    ///
    /// 目的是让「刚写完就能自己核对」这件事不用再配一把钥匙：写入和读回
    /// 走同一个令牌。这条读的路同样是非官方的（网页版自己用的那个接口），
    /// 佳明改版可能失效——所以 `ferry run check` 里它只是备选，官方
    /// Personal API 有密钥时优先走那条。
    pub fn activities(
        &self,
        from: chrono::NaiveDate,
        to: chrono::NaiveDate,
    ) -> Result<Vec<crate::personal::Activity>> {
        let base = self.api_base();
        match crate::personal::fetch_activities(
            &self.agent,
            &base,
            &self.tokens.access_token,
            from,
            to,
        ) {
            Ok(v) => Ok(v),
            Err(crate::personal::ReadError::Rejected(code)) => anyhow::bail!(
                "登录态失效了（HTTP {code}）。重跑 ferry run login，再跑一次 ferry run check"
            ),
            Err(crate::personal::ReadError::Other(e)) => Err(e),
        }
    }

    /// 传完不算完：回活动列表里查一遍，确认真的进了账号。
    ///
    /// 佳明回 202 只是「收下了，后台还在处理」。这个项目有条硬规矩：
    /// 屏幕上说成功不算数，得在列表里真看见那一条。所以这里按本地每一场
    /// 去列表里对，对上了才算到了。
    pub fn confirm(&self, acts: &[crate::activity::Activity]) -> Result<ConfirmResult> {
        confirm_uploaded(
            &self.agent,
            &self.api_base(),
            &self.tokens.access_token,
            acts,
            4,
            std::time::Duration::from_secs(2),
        )
    }

    /// 读一条活动的详情。删之前必须先读——它是「我要删的到底是不是你以为的那条」
    /// 唯一的答案来源。
    pub fn activity(&self, id: i64) -> Result<ActivityCard> {
        fetch_activity(&self.agent, &self.api_base(), &self.tokens.access_token, id)
    }

    /// 从 Connect 删掉一条活动。删不掉就报错，不要报成功。
    pub fn delete_activity(&self, id: i64) -> Result<()> {
        erase_activity(&self.agent, &self.api_base(), &self.tokens.access_token, id)
    }

    /// 活动接口的基址。测试用 `FERRY_CONNECT_BASE` 指到假服务器。
    fn api_base(&self) -> String {
        match std::env::var("FERRY_CONNECT_BASE") {
            Ok(b) if !b.trim().is_empty() => b.trim().to_string(),
            _ => format!("https://connectapi.{}", self.region.domain()),
        }
    }
}

/// 一条活动的身份卡。
///
/// 删除是不可逆的，所以动手前先把这几样念给人听：哪天、叫什么、多远、多久、编号几号。
/// 只留这几项是有意的——佳明的 `isManualActivity` 之类字段区分不出「用户录的」和
/// 「第三方写进去的」（ferry 自己传的马拉松也是 true），拿它当依据只会误导人。
#[derive(Clone, Debug)]
pub struct ActivityCard {
    pub id: i64,
    pub name: String,
    /// 佳明给的本地开始时间原文，形如 `2026-09-01T15:00:00.0`
    pub start_local: String,
    pub distance_m: f64,
    pub duration_secs: f64,
    /// 原始 JSON，删之前原样备份一份，后悔了还能查
    pub raw: serde_json::Value,
}

impl ActivityCard {
    /// 给人看的一行：`2026-09-01 15:00 · 西安市 跑步 · 0.2886 km · 10:01 · 编号 667520489`
    pub fn line(&self) -> String {
        let when: String = self
            .start_local
            .chars()
            .take(16)
            .collect::<String>()
            .replace('T', " ");
        let when = if when.trim().is_empty() {
            "时间未知".to_string()
        } else {
            when
        };
        format!(
            "{} · {} · {} · {} · 编号 {}",
            when,
            self.name,
            crate::activity::model::format_km(self.distance_m),
            crate::activity::model::format_duration(self.duration_secs.round().max(0.0) as u32),
            self.id
        )
    }

    /// 像不像真跑出来的：3 公里以上、15 分钟以上。
    /// 只用来在删除前多提醒一句——不是判据，决定权还是人。
    pub fn looks_like_real_run(&self) -> bool {
        self.distance_m >= 3000.0 && self.duration_secs >= 900.0
    }
}

fn card_from_json(v: &serde_json::Value) -> ActivityCard {
    let summary = v.get("summaryDTO");
    let text = |key: &str| -> String {
        summary
            .and_then(|s| s.get(key))
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string()
    };
    let num = |key: &str| -> f64 {
        summary
            .and_then(|s| s.get(key))
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0)
    };
    let name = v
        .get("activityName")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("（没有名字）")
        .to_string();
    ActivityCard {
        id: v.get("activityId").and_then(|x| x.as_i64()).unwrap_or(0),
        name,
        start_local: text("startTimeLocal"),
        distance_m: num("distance"),
        duration_secs: num("duration"),
        raw: v.clone(),
    }
}

fn fetch_activity(agent: &ureq::Agent, base: &str, token: &str, id: i64) -> Result<ActivityCard> {
    let url = format!(
        "{}/activity-service/activity/{id}",
        base.trim_end_matches('/')
    );
    let r = with_di_headers(agent.get(&url))
        .set("Authorization", &format!("Bearer {token}"))
        .call();
    match r {
        Ok(resp) => {
            let text = resp.into_string().unwrap_or_default();
            let v = serde_json::from_str(&text)
                .with_context(|| format!("返回的不是 JSON：{}", truncate(&text, 200)))?;
            Ok(card_from_json(&v))
        }
        Err(ureq::Error::Status(404, _)) => {
            anyhow::bail!("编号 {id} 在 Connect 里找不到（编号抄错了？）")
        }
        Err(ureq::Error::Status(code, _)) if code == 401 || code == 403 => {
            anyhow::bail!("读不到这条活动（HTTP {code}）：登录态失效了，重跑 ferry run login")
        }
        Err(e) => anyhow::bail!("{}", describe(e)),
    }
}

fn erase_activity(agent: &ureq::Agent, base: &str, token: &str, id: i64) -> Result<()> {
    let url = format!(
        "{}/activity-service/activity/{id}",
        base.trim_end_matches('/')
    );
    match with_di_headers(agent.delete(&url))
        .set("Authorization", &format!("Bearer {token}"))
        .call()
    {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(404, _)) => {
            anyhow::bail!("编号 {id} 本来就不在（可能已经被删过了）")
        }
        Err(ureq::Error::Status(code, _)) if code == 401 || code == 403 => {
            anyhow::bail!("删除被拒（HTTP {code}）：登录态失效了，重跑 ferry run login")
        }
        Err(e) => anyhow::bail!("删除失败：{}", describe(e)),
    }
}

/// 回活动列表里核对：本地这几场，到底哪几场真的进了账号。
///
/// 佳明收下文件（202）之后还要处理一会儿，所以这里会隔两秒再问一遍。
/// `tries` / `pause` 是为了测试：测试里只问一次、不睡。
fn confirm_uploaded(
    agent: &ureq::Agent,
    base: &str,
    token: &str,
    acts: &[crate::activity::Activity],
    tries: usize,
    pause: std::time::Duration,
) -> Result<ConfirmResult> {
    let mut out = ConfirmResult::default();
    if acts.is_empty() {
        return Ok(out);
    }
    let days: Vec<chrono::NaiveDate> = acts
        .iter()
        .map(|a| a.start.with_timezone(&chrono::Local).date_naive())
        .collect();
    let from = *days
        .iter()
        .min()
        .unwrap_or(&chrono::Local::now().date_naive())
        - chrono::Duration::days(1);
    let to = *days
        .iter()
        .max()
        .unwrap_or(&chrono::Local::now().date_naive())
        + chrono::Duration::days(1);

    let mut pending: Vec<usize> = (0..acts.len()).collect();
    for attempt in 0..tries.max(1) {
        if attempt > 0 && !pending.is_empty() {
            std::thread::sleep(pause);
        }
        let list = match crate::personal::fetch_activities(agent, base, token, from, to) {
            Ok(v) => v,
            Err(crate::personal::ReadError::Rejected(code)) => {
                anyhow::bail!("登录态失效了（HTTP {code}）。重跑 ferry run login 再试")
            }
            Err(crate::personal::ReadError::Other(e)) => return Err(e),
        };
        let mut used: std::collections::HashSet<i64> = out.hits.iter().map(|(_, id)| *id).collect();
        pending.retain(|&i| {
            match list
                .iter()
                .find(|db| !used.contains(&db.id) && same_run(db, &acts[i]))
            {
                Some(db) => {
                    used.insert(db.id);
                    out.hits.push((i, db.id));
                    false
                }
                None => true,
            }
        });
        if pending.is_empty() {
            break;
        }
    }
    out.missing = pending;
    Ok(out)
}

/// 列表里那条是不是「本地这一场」。
///
/// 开始时刻（本地时区，容差 2 分钟）+ 距离（容差 2%，至少 50 米）+ 时长（容差 2 分钟）
/// 三样一起认。只比距离会认错——同一个账号里同一天跑两趟 5 公里有的是。
fn same_run(db: &crate::personal::Activity, act: &crate::activity::Activity) -> bool {
    let local = act.start.with_timezone(&chrono::Local).naive_local();
    if db.date() != Some(local.date()) {
        return false;
    }
    let (Some(got), Some(want)) = (
        clock_secs(db.start_local.get(11..16).unwrap_or("")),
        clock_secs(&local.format("%H:%M").to_string()),
    ) else {
        return false;
    };
    if (got - want).abs() > 120 {
        return false;
    }
    let tol = (act.distance_m() * 0.02).max(50.0);
    if (db.distance_m - act.distance_m()).abs() > tol {
        return false;
    }
    (db.duration_secs - act.duration_secs() as f64).abs() <= 120.0
}

fn clock_secs(hhmm: &str) -> Option<i64> {
    let (h, m) = hhmm.split_once(':')?;
    Some(h.trim().parse::<i64>().ok()? * 3600 + m.trim().parse::<i64>().ok()? * 60)
}

/// 手动添加活动用的数据。佳明的「手动添加」就是这几样：类型、开始时间、距离、时长。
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
    fn body(&self) -> serde_json::Value {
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
    use chrono::Offset;
    let hours = chrono::Local::now().offset().fix().local_minus_utc() / 3600;
    if hours == 0 {
        "Etc/UTC".to_string()
    } else {
        // IANA 的 Etc/GMT 系列符号是反的：UTC+8 叫 Etc/GMT-8
        format!("Etc/GMT{}", -hours)
    }
}

/// 写入成功后的回执。编号有就记下来，方便账单和核对。
pub struct Uploaded {
    pub id: Option<i64>,
    pub note: String,
}

impl Client {
    /// 往 Connect 里「手动添加活动」——不需要轨迹文件，只要有摘要。
    ///
    /// 走的是网页版手动添加时用的那个接口。非官方，佳明改版可能失效；
    /// 失败时调用方要能退回「生成清单、人手填」，所以这里把原因说清楚。
    pub fn add_manual_activity(&self, act: &ManualActivity) -> Result<Uploaded> {
        let body = act.body();

        let domain = self.region.domain();
        // connectapi 是 gccli / python-garminconnect 都在用的那一个；后面两个只是
        // 万一佳明换域名时的退路。FERRY_CONNECT_BASE 是给本地假服务器验证用的。
        let urls = match std::env::var("FERRY_CONNECT_BASE") {
            Ok(base) if !base.trim().is_empty() => vec![format!(
                "{}/activity-service/activity",
                base.trim().trim_end_matches('/')
            )],
            _ => vec![
                format!("https://connectapi.{domain}/activity-service/activity"),
                format!("https://connect.{domain}/modern/proxy/activity-service/activity"),
                format!("https://connect.{domain}/activity-service/activity"),
            ],
        };
        let mut last_err = String::new();
        for url in urls {
            let r = self
                .agent
                .post(&url)
                .set("User-Agent", APP_UA)
                .set(
                    "Authorization",
                    &format!("Bearer {}", self.tokens.access_token),
                )
                .set("Accept", "application/json")
                .set("Content-Type", "application/json")
                .send_string(&body.to_string());

            match r {
                Ok(resp) => {
                    let text = resp.into_string().unwrap_or_default();
                    let id = id_from(&text);
                    let mut note = match id {
                        Some(id) => format!("已写入，活动编号 {id}"),
                        None => format!(
                            "接口返回成功：{}",
                            text.chars().take(120).collect::<String>()
                        ),
                    };
                    // 建活动的接口不收描述，得单独补一次；失败不算写入失败
                    if let (Some(id), false) = (id, act.description.trim().is_empty()) {
                        if let Err(e) = self.set_description(&url, id, &act.description) {
                            note.push_str(&format!("（备注没写上：{e}）"));
                        }
                    }
                    return Ok(Uploaded { note, id });
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let text = resp.into_string().unwrap_or_default();
                    if code == 401 {
                        anyhow::bail!("登录态失效（401），重跑 ferry run login");
                    }
                    if code == 403 {
                        // 403 有两种来源：登录态过期，或者国区网关把这个接口挡住了。
                        // 不区分清楚就会让人一直重登，所以把两条路都说出来。
                        anyhow::bail!(
                            "被拒（403）：可能登录态过期，也可能国区不对外开放这个接口。{}",
                            if text.contains("ForbiddenException") {
                                "（网关回的是 ForbiddenException，更像后者；照清单在网页上填更快）"
                            } else {
                                ""
                            }
                        );
                    }
                    if code == 404 {
                        last_err = format!("{code}");
                        continue; // 换下一个域名
                    }
                    anyhow::bail!(
                        "接口不收（HTTP {code}）：{}",
                        text.chars().take(160).collect::<String>()
                    );
                }
                Err(e) => last_err = describe(e),
            }
        }
        anyhow::bail!("手动添加接口不可用（{last_err}），先用生成的清单在网页上填")
    }

    /// 补写活动备注。新建接口不认 description，得再 PUT 一次活动本体
    /// （python-garminconnect 的 `set_activity_description` 就是这么做的）。
    fn set_description(&self, create_url: &str, id: i64, desc: &str) -> Result<()> {
        let url = format!("{}/{}", create_url.trim_end_matches('/'), id);
        let body = serde_json::json!({ "activityId": id, "description": desc }).to_string();
        let r = self
            .agent
            .put(&url)
            .set("User-Agent", APP_UA)
            .set(
                "Authorization",
                &format!("Bearer {}", self.tokens.access_token),
            )
            .set("Accept", "application/json")
            .set("Content-Type", "application/json")
            .send_string(&body);
        match r {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(code, _)) => anyhow::bail!("HTTP {code}"),
            Err(e) => anyhow::bail!("{}", describe(e)),
        }
    }
}

/// 新建活动的回执里取活动编号。佳明有时给数字、有时给字符串。
fn id_from(text: &str) -> Option<i64> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    match v.get("activityId") {
        Some(serde_json::Value::Number(n)) => n.as_i64(),
        Some(serde_json::Value::String(s)) => s.parse().ok(),
        _ => None,
    }
}

#[derive(Debug)]
enum UploadResult {
    Ok,
    /// 佳明收下了、正在后台处理（HTTP 202，成功和失败两个列表都是空的）。
    /// 这不算「已经在账号里了」，得回活动列表里查到才算数。
    Accepted,
    Duplicate,
    /// 佳明的回复既不说成功、也不说重复：空回复、HTML 错误页、
    /// 结构看不懂的 JSON 都算这一类。只能当「没验上」——报喜比报错更坏。
    Unknown(String),
}

/// 佳明上传接口的返回五花八门：成功给 successes，重复会在 failures 的文案里说。
///
/// 关键是**看不懂的时候算作什么**。以前这里默认算成功，于是佳明回一页 HTML
/// 错误页也会被记成「上传成功」——用户以为进去了，其实没有，等到去网页上
/// 找不到才发现，那时早就没法归因了。现在只有明确看到 successes、或者
/// 202 收下，才算过了这一关；真正进没进去，靠后面的活动列表核对。
fn classify(status: u16, text: &str) -> UploadResult {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        if let Some(result) = v.get("detailedImportResult") {
            let ok = result
                .get("successes")
                .and_then(|s| s.as_array())
                .map(|a| !a.is_empty())
                .unwrap_or(false);
            if ok {
                return UploadResult::Ok;
            }
            let msg = result
                .get("failures")
                .and_then(|f| f.as_array())
                .and_then(|a| a.first())
                .and_then(|f| f.get("messages"))
                .and_then(|m| m.as_array())
                .and_then(|a| a.first())
                .and_then(|m| m.get("content"))
                .and_then(|c| c.as_str())
                .unwrap_or("")
                .to_lowercase();
            if msg.contains("duplicate") || msg.contains("already") || msg.contains("exist") {
                return UploadResult::Duplicate;
            }
            if !msg.is_empty() {
                return UploadResult::Unknown(msg);
            }
            // 两个列表都空：202 就是「收下待处理」，别的状态码仍然当没看懂。
            return if status == 202 {
                UploadResult::Accepted
            } else {
                UploadResult::Unknown("佳明说没导进去，但没给原因".into())
            };
        }
    }

    let snippet: String = text.trim().chars().take(80).collect();
    if snippet.to_lowercase().contains("duplicate") {
        return UploadResult::Duplicate;
    }
    if snippet.is_empty() {
        return if status == 202 {
            UploadResult::Accepted
        } else {
            UploadResult::Unknown("回复是空的".into())
        };
    }
    UploadResult::Unknown(snippet)
}

#[derive(Default)]
struct CookieJar(Vec<(String, String)>);

impl CookieJar {
    fn absorb(&mut self, resp: &ureq::Response) {
        for raw in resp.all("set-cookie") {
            let first = raw.split(';').next().unwrap_or("").trim();
            if let Some((k, v)) = first.split_once('=') {
                let k = k.trim().to_string();
                if !k.is_empty() && !k.to_lowercase().contains("expired") {
                    self.0.retain(|(name, _)| name != &k);
                    self.0.push((k, v.trim().to_string()));
                }
            }
        }
    }

    fn header(&self) -> String {
        self.0
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// 换 token 用的 App 身份。DI 端点要 Basic 认证，用户名是 client_id、密码空。
const DI_CLIENT_ID: &str = "GARMIN_CONNECT_MOBILE_ANDROID_DI_2025Q2";
const DI_UA: &str = "GCM-Android-5.23";
const DI_UA_FULL: &str = "com.garmin.android.apps.connectmobile/5.23; ; Google/sdk_gphone64_arm64/google; Android/33; Dalvik/2.1.0";

/// 服务票据换 Bearer token，返回 (access, refresh, expires_in)。
///
/// 佳明 App 现在走 DI 直换；老的「OAuth1 预授权 → OAuth2」还留着当退路。
/// 票据是一次性的：先试的那条一旦把它用掉，后试的失败是正常的。
fn exchange_ticket(
    agent: &ureq::Agent,
    domain: &str,
    ticket: &str,
    login_url: &str,
    consumer: &(String, String),
    cookie: &str,
) -> Result<(String, Option<String>, i64)> {
    match di_exchange(agent, domain, ticket, login_url) {
        Ok(t) => Ok(t),
        Err(di_err) => match legacy_exchange(agent, domain, ticket, login_url, consumer, cookie) {
            Ok(t) => Ok(t),
            Err(old_err) => anyhow::bail!(
                "两种换令牌方式都没成。\n  DI 直换（App 现在用的）：{di_err:#}\n  \
                 老路（OAuth1 预授权）：{old_err:#}\n  \
                 票据只能用一次——如果第一条已经把它消费掉，第二条失败是正常的。"
            ),
        },
    }
}

/// DI 端点要的那一串「我是安卓 App」的头。换令牌和续期都用它，别各写一份。
fn with_di_headers(req: ureq::Request) -> ureq::Request {
    req.set("Accept", "application/json,text/html;q=0.9,*/*;q=0.8")
        .set("Cache-Control", "no-cache")
        .set("User-Agent", DI_UA)
        .set("X-Garmin-User-Agent", DI_UA_FULL)
        .set("X-Garmin-Paired-App-Version", "10861")
        .set("X-Garmin-Client-Platform", "Android")
        .set("X-App-Ver", "10861")
        .set("X-Lang", "en")
        .set("X-GCExperience", "GC5")
        .set("Accept-Language", "en-US,en;q=0.9")
}

/// 用 refresh token 换一个新的 access token。
///
/// 佳明给的 access token 只有一天。登录一次的承诺要真，就得靠这一步续下去——
/// 否则「以后不用再登」第二天就成了假话。佳明可能随续期换发新的
/// refresh token（轮换），所以调用方必须把返回的刷新令牌存回去。
fn refresh_access(
    agent: &ureq::Agent,
    domain: &str,
    refresh_token: &str,
) -> Result<(String, Option<String>, i64)> {
    let url = format!("https://diauth.{domain}/di-oauth2-service/oauth/token");
    let form = vec![
        ("grant_type".to_string(), "refresh_token".to_string()),
        ("client_id".to_string(), DI_CLIENT_ID.to_string()),
        ("refresh_token".to_string(), refresh_token.to_string()),
    ];
    let basic = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!("{DI_CLIENT_ID}:"),
    );
    let r = with_di_headers(agent.post(&url))
        .set("Authorization", &format!("Basic {basic}"))
        .set("Content-Type", "application/x-www-form-urlencoded")
        .send_string(&form_encode(&form));

    let v = read_json(r).context("续期失败")?;
    let access = v
        .get("access_token")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .context("续期没返回 access_token")?
        .to_string();
    let refresh = v
        .get("refresh_token")
        .and_then(|x| x.as_str())
        .map(str::to_string);
    let expires_in = v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(0);
    Ok((access, refresh, expires_in))
}

/// DI 直换：POST diauth.<区>/di-oauth2-service/oauth/token。
///
/// 结构照 gccli 的 `exchangeServiceTicket`：四个表单字段 + Basic(client_id:) +
/// 一串「我是安卓 App」的头。grant_type 里那个地址写死 garmin.com，国区也一样，
/// 这是佳明自己的常量。
fn di_exchange(
    agent: &ureq::Agent,
    domain: &str,
    ticket: &str,
    service_url: &str,
) -> Result<(String, Option<String>, i64)> {
    let url = format!("https://diauth.{domain}/di-oauth2-service/oauth/token");
    let form = vec![
        ("client_id".to_string(), DI_CLIENT_ID.to_string()),
        ("service_ticket".to_string(), ticket.to_string()),
        (
            "grant_type".to_string(),
            "https://connectapi.garmin.com/di-oauth2-service/oauth/grant/service_ticket"
                .to_string(),
        ),
        ("service_url".to_string(), service_url.to_string()),
    ];
    let basic = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        format!("{DI_CLIENT_ID}:"),
    );
    let r = with_di_headers(agent.post(&url))
        .set("Authorization", &format!("Basic {basic}"))
        .set("Content-Type", "application/x-www-form-urlencoded")
        .send_string(&form_encode(&form));

    let v = read_json(r).context("DI 换令牌失败")?;
    let access = v
        .get("access_token")
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .context("DI 没返回 access_token")?
        .to_string();
    let refresh = v
        .get("refresh_token")
        .and_then(|x| x.as_str())
        .map(str::to_string);
    let expires_in = v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(0);
    Ok((access, refresh, expires_in))
}

/// 老路：先换 OAuth1 票据，再换 OAuth2 access token。
fn legacy_exchange(
    agent: &ureq::Agent,
    domain: &str,
    ticket: &str,
    login_url: &str,
    consumer: &(String, String),
    cookie: &str,
) -> Result<(String, Option<String>, i64)> {
    let preauth = format!("https://connectapi.{domain}/oauth-service/oauth/preauthorized");
    let query = vec![
        ("ticket".to_string(), ticket.to_string()),
        ("login-url".to_string(), login_url.to_string()),
        ("accepts-mfa-tokens".to_string(), "true".to_string()),
    ];
    let auth = oauth_header("GET", &preauth, &query, &[], consumer, "", "")?;
    let text = agent
        .get(&format!("{preauth}?{}", form_encode(&query)))
        .set("User-Agent", APP_UA)
        .set("Authorization", &auth)
        .set("Cookie", cookie)
        .call()
        .map_err(|e| anyhow::anyhow!("预授权请求没成：{}", describe(e)))?
        .into_string()
        .unwrap_or_default();
    let oauth1 = parse_kv(&text);
    let token = oauth1.get("oauth_token").cloned().unwrap_or_default();
    let secret = oauth1
        .get("oauth_token_secret")
        .cloned()
        .unwrap_or_default();
    if token.is_empty() {
        anyhow::bail!("佳明没给 OAuth1 票据：{}", truncate(&text, 160));
    }

    let exchange = format!("https://connectapi.{domain}/oauth-service/oauth/exchange/user/2.0");
    let body_params = vec![(
        "audience".to_string(),
        "GARMIN_CONNECT_MOBILE_ANDROID_DI".to_string(),
    )];
    let auth = oauth_header(
        "POST",
        &exchange,
        &[],
        &body_params,
        consumer,
        &token,
        &secret,
    )?;
    let v = read_json(
        agent
            .post(&exchange)
            .set("User-Agent", APP_UA)
            .set("Authorization", &auth)
            .set("Content-Type", "application/x-www-form-urlencoded")
            .send_string(&form_encode(&body_params)),
    )
    .context("换 access token 失败")?;
    let access = v
        .get("access_token")
        .and_then(|x| x.as_str())
        .context("没拿到 access token")?
        .to_string();
    let refresh = v
        .get("refresh_token")
        .and_then(|x| x.as_str())
        .map(str::to_string);
    let expires_in = v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(0);
    Ok((access, refresh, expires_in))
}

fn read_json(r: std::result::Result<ureq::Response, ureq::Error>) -> Result<serde_json::Value> {
    match r {
        Ok(resp) => {
            let text = resp.into_string().unwrap_or_default();
            serde_json::from_str(&text)
                .with_context(|| format!("返回的不是 JSON：{}", truncate(&text, 200)))
        }
        Err(ureq::Error::Status(code, resp)) => {
            let text = resp.into_string().unwrap_or_default();
            anyhow::bail!("HTTP {code}: {}", truncate(&text, 200))
        }
        Err(e) => anyhow::bail!("{}", describe(e)),
    }
}

fn describe(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, resp) => {
            format!(
                "HTTP {code}: {}",
                truncate(&resp.into_string().unwrap_or_default(), 200)
            )
        }
        ureq::Error::Transport(t) => t.to_string(),
    }
}

fn truncate(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        s.to_string()
    } else {
        chars[..n].iter().collect::<String>() + "…"
    }
}

fn prompt_line(prompt: &str) -> Result<String> {
    use std::io::Write;
    print!("{prompt}");
    std::io::stdout().flush().ok();
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(s.trim().to_string())
}

fn form_encode(params: &[(String, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn parse_kv(s: &str) -> std::collections::HashMap<String, String> {
    s.trim()
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (dec(k), dec(v)))
        .collect()
}

/// RFC 3986 百分号编码（OAuth1 签名要求只保留 unreserved 字符）。
fn enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn dec(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// 生成 OAuth1 的 Authorization 头。
///
/// GET 时把 query 参数算进签名；POST 表单时把 body 参数也算进去（OAuth1 规范要求）。
///
/// 返回 Result 只是因为 HMAC 的 `new_from_slice` 签名上写着会失败（长度非法）。
/// HMAC 实际上接受任意长度密钥，所以这里永远成功；但「永远成功」不该由
/// `expect` 来断言——那是 panic，用户看到的是程序崩了，不是报错。
fn oauth_header(
    method: &str,
    url: &str,
    query: &[(String, String)],
    body: &[(String, String)],
    consumer: &(String, String),
    token: &str,
    token_secret: &str,
) -> Result<String> {
    let nonce = format!(
        "{:x}{:x}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0),
        std::process::id()
    );
    let timestamp = chrono::Utc::now().timestamp().to_string();

    let mut params: Vec<(String, String)> = vec![
        ("oauth_consumer_key".into(), consumer.0.clone()),
        ("oauth_nonce".into(), nonce.clone()),
        ("oauth_signature_method".into(), "HMAC-SHA1".into()),
        ("oauth_timestamp".into(), timestamp.clone()),
        ("oauth_version".into(), "1.0".into()),
    ];
    if !token.is_empty() {
        params.push(("oauth_token".into(), token.to_string()));
    }
    params.extend(query.iter().cloned());
    params.extend(body.iter().cloned());

    params.sort_by(|a, b| {
        enc(&a.0)
            .cmp(&enc(&b.0))
            .then_with(|| enc(&a.1).cmp(&enc(&b.1)))
    });
    let param_str = params
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&");

    let base_url = url.split('?').next().unwrap_or(url);
    let base = format!(
        "{}&{}&{}",
        method.to_uppercase(),
        enc(base_url),
        enc(&param_str)
    );
    let key = format!("{}&{}", enc(&consumer.1), enc(token_secret));

    type HmacSha1 = Hmac<Sha1>;
    let mut mac = HmacSha1::new_from_slice(key.as_bytes())
        .context("拼 OAuth1 签名时密钥长度不对（正常不会发生）")?;
    mac.update(base.as_bytes());
    let sig = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        mac.finalize().into_bytes(),
    );

    let mut header = format!(
        "OAuth oauth_consumer_key=\"{}\", oauth_nonce=\"{}\", oauth_signature=\"{}\", oauth_signature_method=\"HMAC-SHA1\", oauth_timestamp=\"{}\", oauth_version=\"1.0\"",
        enc(&consumer.0),
        enc(&nonce),
        enc(&sig),
        enc(&timestamp)
    );
    if !token.is_empty() {
        header.push_str(&format!(", oauth_token=\"{}\"", enc(token)));
    }
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_encoding_matches_rfc3986() {
        assert_eq!(enc("a b"), "a%20b");
        assert_eq!(enc("~-._"), "~-._");
        assert_eq!(enc("途"), "%E9%80%94");
        assert_eq!(dec("%E9%80%94"), "途");
    }

    #[test]
    fn region_aliases() {
        assert_eq!(Region::parse("cn"), Some(Region::Cn));
        assert_eq!(Region::parse("国区"), Some(Region::Cn));
        assert_eq!(Region::parse("global"), Some(Region::Global));
        assert_eq!(Region::parse("mars"), None);
    }

    #[test]
    fn oauth_header_has_required_fields() {
        let consumer = ("key".to_string(), "secret".to_string());
        let query = vec![("ticket".to_string(), "ST-1".to_string())];
        let h = oauth_header(
            "GET",
            "https://example.com/x",
            &query,
            &[],
            &consumer,
            "",
            "",
        )
        .unwrap();
        for k in [
            "oauth_consumer_key",
            "oauth_nonce",
            "oauth_signature",
            "oauth_signature_method",
            "oauth_timestamp",
        ] {
            assert!(h.contains(k), "缺少 {k}: {h}");
        }
        assert!(h.starts_with("OAuth "));
    }

    #[test]
    fn duplicate_upload_is_not_counted_as_success() {
        // 三个关键词各测一遍：只写一个的话，把 `||` 改成 `&&` 照样能过。
        for word in [
            "Duplicate Activity",
            "Activity already imported",
            "Activity exists",
        ] {
            let body = format!(
                r#"{{"detailedImportResult":{{"failures":[{{"messages":[{{"content":"{word}"}}]}}]}}}}"#
            );
            assert!(
                matches!(classify(409, &body), UploadResult::Duplicate),
                "重复上传该判成跳过：{word}"
            );
        }
        let ok = r#"{"detailedImportResult":{"successes":[{"internalId":1}]}}"#;
        assert!(matches!(classify(200, ok), UploadResult::Ok));
    }

    #[test]
    fn 看不懂的回复不能算成功() {
        // 这几种以前全被当成「上传成功」：佳明回一页 HTML 错误页、回空、
        // 或者 JSON 结构变了。用户以为进去了，去网页却找不到，再回来归因已经晚了。
        for body in [
            "",
            "   \n",
            "<html><body>500 Internal Server Error</body></html>",
            r#"{"detailedImportResult":{"successes":[]}}"#,
            r#"{"errorMessage":"something went wrong"}"#,
            "Service Unavailable",
        ] {
            assert!(
                matches!(classify(500, body), UploadResult::Unknown(_)),
                "这段回复不该算成功：{body}"
            );
        }
    }

    #[test]
    fn 没导进去的时候要带上佳明给的原因() {
        let body = r#"{"detailedImportResult":{"failures":[{"messages":[{"content":"Activity is too large"}]}]}}"#;
        match classify(400, body) {
            UploadResult::Unknown(why) => assert!(why.contains("too large"), "原因要带出来：{why}"),
            other => panic!("该判成没导进去：{other:?}"),
        }
    }

    #[test]
    fn 手动活动的请求体用佳明认的那几个字段() {
        // 这个结构不是猜的：照 gccli（Go）CreateManualActivity 和
        // python-garminconnect create_manual_activity 两份实现对齐。
        // 之前用 beginTimestamp + 平铺 distance/name，接口不认。
        let act = ManualActivity {
            name: "2026宝源-金澜榆林马拉松".into(),
            start_local: chrono::NaiveDate::from_ymd_opt(2026, 9, 26)
                .unwrap()
                .and_hms_opt(7, 30, 0)
                .unwrap(),
            distance_m: 42195.0,
            duration_secs: 12602,
            type_key: "running".into(),
            description: "由成绩单导入".into(),
        };
        let v = act.body();
        assert_eq!(v["activityTypeDTO"]["typeKey"], "running");
        assert_eq!(v["accessControlRuleDTO"]["typeKey"], "private");
        assert_eq!(v["activityName"], "2026宝源-金澜榆林马拉松");
        assert_eq!(v["summaryDTO"]["startTimeLocal"], "2026-09-26T07:30:00.000");
        assert_eq!(v["summaryDTO"]["distance"], 42195.0);
        assert_eq!(v["summaryDTO"]["duration"], 12602.0);
        assert!(v["metadataDTO"]["autoCalcCalories"].as_bool().unwrap());
        assert!(!v["timeZoneUnitDTO"]["unitKey"].as_str().unwrap().is_empty());
        assert!(
            v.get("beginTimestamp").is_none(),
            "时间戳那是旧写法，别再塞回来"
        );
    }

    #[test]
    fn 回执里的活动编号数字和字符串都认() {
        assert_eq!(id_from(r#"{"activityId":3456789012}"#), Some(3456789012));
        assert_eq!(id_from(r#"{"activityId":"3456789012"}"#), Some(3456789012));
        assert_eq!(id_from("{}"), None);
    }

    #[test]
    fn 时区取出来是佳明要的那种名字() {
        let tz = time_zone();
        assert!(
            tz.contains('/'),
            "要 Asia/Shanghai 这种带斜杠的 IANA 名，拿到 {tz}"
        );
        assert!(!tz.starts_with(':'), "别把 TZ 的冒号前缀带进去：{tz}");
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::needs_refresh;

    #[test]
    fn 没有期限的时候不去折腾() {
        // 佳明没给 expires_in 时存的是 0。当成「马上过期」会每次都去续，
        // 当成「永不过期」又会在真过期后一直报错。什么都不做最稳。
        assert!(!needs_refresh(0, 1_800_000_000));
    }

    #[test]
    fn 还早就不续() {
        let now = 1_800_000_000;
        assert!(!needs_refresh(now + 3600, now), "还有一小时，别换");
    }

    #[test]
    fn 已经过期就续() {
        let now = 1_800_000_000;
        assert!(needs_refresh(now - 1, now), "过期一秒也是过期");
    }

    #[test]
    fn 快过期就提前续() {
        let now = 1_800_000_000;
        assert!(needs_refresh(now + 30, now), "30 秒后过期，现在就换掉");
        assert!(
            needs_refresh(now + 60, now),
            "正好卡在 60 秒余量上，按「要续」算——宁可早一点"
        );
        assert!(!needs_refresh(now + 120, now), "还有两分钟，不必急");
    }
}

#[cfg(test)]
mod rm_tests {
    use super::*;
    use std::io::{Read, Write};

    /// 极简假服务器：按顺序回几个固定响应，顺手把收到的请求行记下来。
    /// 够用来验证「删的是不是那一条」——这是这个功能唯一真正要紧的事。
    fn fake_server(
        responses: Vec<(u16, String)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for (status, body) in responses {
                let (mut sock, _) = listener.accept().unwrap();
                let mut buf = [0_u8; 8192];
                let n = sock.read(&mut buf).unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                seen.push(head.lines().next().unwrap_or("").to_string());
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes());
            }
            seen
        });
        (format!("http://{addr}"), handle)
    }

    fn detail_json() -> String {
        r#"{"activityId":667520489,"activityName":"西安市 跑步",
            "summaryDTO":{"startTimeLocal":"2026-09-01T15:00:00.0",
                          "distance":288.6000061035156,"duration":601.0}}"#
            .to_string()
    }

    #[test]
    fn 删的是点名的那个编号() {
        let (base, handle) = fake_server(vec![(200, detail_json()), (204, String::new())]);
        let agent = ureq::AgentBuilder::new().build();
        let card = fetch_activity(&agent, &base, "tok", 667520489).unwrap();
        assert_eq!(card.id, 667520489);
        assert_eq!(card.name, "西安市 跑步");
        assert!((card.distance_m - 288.6).abs() < 0.01);
        assert!((card.duration_secs - 601.0).abs() < 0.01);
        assert!(!card.looks_like_real_run(), "288 米不该被当成真实跑步");

        erase_activity(&agent, &base, "tok", 667520489).unwrap();

        let seen = handle.join().unwrap();
        assert_eq!(
            seen[0], "GET /activity-service/activity/667520489 HTTP/1.1",
            "先读详情再删，顺序不能反"
        );
        assert_eq!(
            seen[1],
            "DELETE /activity-service/activity/667520489 HTTP/1.1"
        );
    }

    #[test]
    fn 编号写错时说找不到而不是删失败() {
        let (base, _h) = fake_server(vec![(404, "{}".to_string())]);
        let agent = ureq::AgentBuilder::new().build();
        let err = fetch_activity(&agent, &base, "tok", 1)
            .unwrap_err()
            .to_string();
        assert!(err.contains("找不到"), "实际：{err}");
    }

    #[test]
    fn 删一条已经不在的要说人话() {
        let (base, _h) = fake_server(vec![(404, "{}".to_string())]);
        let agent = ureq::AgentBuilder::new().build();
        let err = erase_activity(&agent, &base, "tok", 1)
            .unwrap_err()
            .to_string();
        assert!(err.contains("本来就不在"), "实际：{err}");
    }

    #[test]
    fn 登录过期时指向登录命令() {
        let (base, _h) = fake_server(vec![(401, "{}".to_string())]);
        let agent = ureq::AgentBuilder::new().build();
        let err = erase_activity(&agent, &base, "tok", 1)
            .unwrap_err()
            .to_string();
        assert!(err.contains("ferry run login"), "实际：{err}");
    }

    #[test]
    fn 真实跑步会被标出来() {
        let json = r#"{"activityId":1,"activityName":"兰州新区马拉松",
            "summaryDTO":{"startTimeLocal":"2026-08-30T07:30:00.0",
                          "distance":42195.0,"duration":13381.0}}"#;
        let v: serde_json::Value = serde_json::from_str(json).unwrap();
        let card = card_from_json(&v);
        assert!(card.looks_like_real_run());
        assert_eq!(
            card.line(),
            "2026-08-30 07:30 · 兰州新区马拉松 · 42.195 km · 3:43:01 · 编号 1"
        );
    }
}

#[cfg(test)]
mod confirm_tests {
    use super::*;
    use crate::activity::{Activity, SourceKind, Sport};
    use chrono::{Local, TimeZone, Utc};
    use std::path::PathBuf;

    fn local_dt(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> chrono::NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, 0)
            .unwrap()
    }

    fn act(local: chrono::NaiveDateTime, dist: f64, dur: u32) -> Activity {
        let start = Local
            .from_local_datetime(&local)
            .single()
            .unwrap()
            .with_timezone(&Utc);
        let mut a = Activity::new(
            start,
            Sport::Running,
            SourceKind::Gpx,
            PathBuf::from("x.gpx"),
        );
        a.summary.distance_m = Some(dist);
        a.summary.duration_secs = Some(dur);
        a
    }

    fn db(local: chrono::NaiveDateTime, dist: f64, dur: f64, id: i64) -> crate::personal::Activity {
        crate::personal::Activity {
            id,
            name: "西安市 跑步".into(),
            distance_m: dist,
            duration_secs: dur,
            type_key: "running".into(),
            start_local: local.format("%Y-%m-%d %H:%M:%S").to_string(),
        }
    }

    #[test]
    fn 三样都对上才算同一场() {
        let a = act(local_dt(2026, 11, 30, 6, 0), 1523.71, 480);
        let same = db(local_dt(2026, 11, 30, 6, 0), 1523.71, 480.0, 1);
        assert!(same_run(&same, &a), "同时对上的才是同一场");

        let other_day = db(local_dt(2026, 11, 29, 6, 0), 1523.71, 480.0, 2);
        assert!(!same_run(&other_day, &a), "差一天不能算");

        let other_hour = db(local_dt(2026, 11, 30, 8, 0), 1523.71, 480.0, 3);
        assert!(
            !same_run(&other_hour, &a),
            "同一天跑两趟，时刻不同不能算同一场"
        );

        let other_dist = db(local_dt(2026, 11, 30, 6, 0), 4000.0, 480.0, 4);
        assert!(!same_run(&other_dist, &a), "距离差太多不能算");

        let other_dur = db(local_dt(2026, 11, 30, 6, 0), 1523.71, 1800.0, 5);
        assert!(!same_run(&other_dur, &a), "距离对了但时长差太多，是另一趟");
    }

    #[test]
    fn 收下了但还在处理不算没看懂() {
        // 2026-11-30 实测：佳明收下文件时回 202，successes 和 failures 都是空的。
        // 以前这种被当成「没看懂佳明的回复」，等于把成功报成了失败。
        let queued = r#"{"detailedImportResult":{"successes":[],"failures":[]}}"#;
        assert!(matches!(classify(202, queued), UploadResult::Accepted));
        assert!(matches!(classify(202, ""), UploadResult::Accepted));
        // 同样的空回复，状态码是 500 时仍然是「没验上」。
        assert!(matches!(classify(500, queued), UploadResult::Unknown(_)));
        assert!(matches!(classify(200, ""), UploadResult::Unknown(_)));
    }

    #[test]
    fn 核对时要在列表里真找到才算数() {
        let start = local_dt(2026, 11, 30, 6, 0);
        let a = act(start, 1523.71, 480);
        let listed = db(start, 1523.71, 480.0, 667625975);
        let body = serde_json::json!([{
            "activityId": listed.id,
            "activityName": listed.name,
            "distance": listed.distance_m,
            "duration": listed.duration_secs,
            "startTimeLocal": listed.start_local,
            "activityType": {"typeId": 1, "typeKey": "running"}
        }])
        .to_string();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 8192];
            let _ = sock.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes());
        });

        let agent = ureq::AgentBuilder::new().build();
        let base = format!("http://{addr}");
        let conf =
            confirm_uploaded(&agent, &base, "tok", &[a], 1, std::time::Duration::ZERO).unwrap();
        assert_eq!(
            conf.hits,
            vec![(0, 667625975)],
            "查到了要说清是哪一场、编号多少"
        );
        assert!(conf.missing.is_empty());
    }
}
