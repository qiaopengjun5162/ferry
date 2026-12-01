//! Garmin Connect 直传。
//!
//! 官方开发者平台只给「读」（Personal 是 pull only，Business 是 Garmin 推给你），
//! 没有任何一条公开接口能把活动写进用户账号。所以这里走的是佳明 App 自己用的
//! 登录流程：账号密码 → 服务票据 → OAuth1 → OAuth2，然后拿 Bearer 调上传接口。
//!
//! 这是非官方通道。它不会碰你账号里的数据以外的东西，但佳明随时可能改流程，
//! 所以出错时一律给出「改用网页导入」的退路，而不是让人卡在报错里。

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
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
            let (access, new_refresh, expires_in) = refresh_access(
                &agent,
                &AuthBases::for_domain(region.domain()),
                refresh.trim(),
            )
            .map_err(|e| {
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
            None => prompt_line("佳明账号（邮箱）: ", std::io::stdin().lock())?,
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
                let code = prompt_line("验证码: ", std::io::stdin().lock())?;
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
            &AuthBases::for_domain(domain),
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
mod auth;
mod manual;
mod records;
mod upload;

pub(crate) use auth::*;
pub use manual::{ManualActivity, time_zone};
pub(crate) use records::*;
pub use records::{ActivityCard, ledger_matches};
pub use upload::Uploaded;
pub(crate) use upload::*;

#[cfg(test)]
mod tests;
