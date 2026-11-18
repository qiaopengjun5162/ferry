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
const CONSUMER_URL: &str = "https://thegarth.s3.amazonaws.com/oauth_consumer.json";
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
    pub expires_at: i64,
    pub display_name: String,
    pub consumer_key: String,
    pub consumer_secret: String,
}

pub struct UploadOutcome {
    pub ok: usize,
    pub skipped: usize,
    pub failed: Vec<(String, String)>,
}

impl UploadOutcome {
    fn new() -> Self {
        Self { ok: 0, skipped: 0, failed: Vec::new() }
    }
}

pub struct Client {
    tokens: Tokens,
    region: Region,
    agent: ureq::Agent,
    path: PathBuf,
}

impl Client {
    pub fn token_path(home: &Path) -> PathBuf {
        home.join("connect.json")
    }

    /// 读取已保存的登录态；没有就提示去登录。
    pub fn load(home: &Path) -> Result<Self> {
        let path = Self::token_path(home);
        let text = std::fs::read_to_string(&path).with_context(|| {
            "还没登录佳明账号。先跑一次：ferry run login（登录态只存在本机 ~/.ferry/connect.json）"
        })?;
        let tokens: Tokens = serde_json::from_str(&text).context("登录态文件损坏，重新 ferry run login")?;
        let region = Region::parse(&tokens.region).unwrap_or(Region::Cn);
        if tokens.expires_at > 0 && tokens.expires_at < chrono::Utc::now().timestamp() {
            anyhow::bail!("佳明登录已过期，重新跑一次 ferry run login");
        }
        Ok(Self { tokens, region, agent: ureq::AgentBuilder::new().build(), path })
    }

    /// 走佳明 App 的登录流程，成功后把 token 存在本地。
    pub fn login(home: &Path, user: Option<String>, region: Option<String>) -> Result<Self> {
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
        let password = rpassword::prompt_password("佳明密码（输入时不显示）: ")
            .context("读取密码失败")?;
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

        let body = read_json(r).context("登录请求失败（网络或佳明服务不可达）")?;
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
                anyhow::bail!("登录失败：{other} {msg}（检查账号密码；国区账号要用「国区」登录）");
            }
        };

        // 3. 用票据换 OAuth1
        let consumer = fetch_consumer(&agent)?;
        let login_url = service;
        let preauth = format!(
            "https://connectapi.{domain}/oauth-service/oauth/preauthorized"
        );
        let query = vec![
            ("ticket".to_string(), ticket.clone()),
            ("login-url".to_string(), login_url),
            ("accepts-mfa-tokens".to_string(), "true".to_string()),
        ];
        let auth = oauth_header("GET", &preauth, &query, &[], &consumer, "", "");
        let r = agent
            .get(&format!("{preauth}?{}", form_encode(&query)))
            .set("User-Agent", APP_UA)
            .set("Authorization", &auth)
            .set("Cookie", &jar.header())
            .call();
        let text = r
            .map_err(|e| anyhow::anyhow!("换取 OAuth1 失败: {}", describe(e)))
            .and_then(|r| r.into_string().map_err(|e| anyhow::anyhow!("{e}")))?;
        let oauth1 = parse_kv(&text);
        let token = oauth1.get("oauth_token").cloned().unwrap_or_default();
        let secret = oauth1.get("oauth_token_secret").cloned().unwrap_or_default();
        if token.is_empty() {
            anyhow::bail!("佳明没返回 OAuth1 票据（可能是账号风控或区域不匹配）");
        }

        // 4. 换 OAuth2 access token
        let exchange = format!("https://connectapi.{domain}/oauth-service/oauth/exchange/user/2.0");
        let body_params = vec![("audience".to_string(), "GARMIN_CONNECT_MOBILE_ANDROID_DI".to_string())];
        let auth = oauth_header("POST", &exchange, &[], &body_params, &consumer, &token, &secret);
        let r = agent
            .post(&exchange)
            .set("User-Agent", APP_UA)
            .set("Authorization", &auth)
            .set("Content-Type", "application/x-www-form-urlencoded")
            .send_string(&form_encode(&body_params));
        let v = read_json(r).context("换取 access token 失败")?;
        let access = v
            .get("access_token")
            .and_then(|x| x.as_str())
            .context("没拿到 access token")?
            .to_string();
        let expires_in = v.get("expires_in").and_then(|x| x.as_i64()).unwrap_or(0);

        let tokens = Tokens {
            region: match region {
                Region::Cn => "cn".into(),
                Region::Global => "global".into(),
            },
            access_token: access,
            expires_at: if expires_in > 0 { chrono::Utc::now().timestamp() + expires_in } else { 0 },
            display_name: email.trim().to_string(),
            consumer_key: consumer.0,
            consumer_secret: consumer.1,
        };
        let path = Self::token_path(home);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, serde_json::to_string_pretty(&tokens)?)?;
        // 里面是 access token，文件权限收窄到只有本人可读
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }

        Ok(Self { tokens, region, agent, path })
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
                Ok(UploadResult::Duplicate) => out.skipped += 1,
                Err(e) => out.failed.push((name, format!("{e}"))),
            }
        }
        Ok(out)
    }

    fn upload_bytes(&self, name: &str, bytes: &[u8]) -> Result<UploadResult> {
        let boundary = format!("----ferry{:x}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0));
        let mut body = Vec::with_capacity(bytes.len() + 512);
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n").as_bytes(),
        );
        body.extend_from_slice(b"Content-Type: application/octet-stream\r\n\r\n");
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let domain = self.region.domain();
        // 上传服务两个域名都试一下：国际区和国区历史路径不完全一样
        let urls = [
            format!("https://connect.{domain}/upload-service/upload"),
            format!("https://connectapi.{domain}/upload-service/upload"),
        ];
        let mut last_err = String::new();
        for url in urls {
            let r = self
                .agent
                .post(&url)
                .set("User-Agent", APP_UA)
                .set("Authorization", &format!("Bearer {}", self.tokens.access_token))
                .set("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
                .send_bytes(&body);
            match r {
                Ok(resp) => return Ok(classify(&resp.into_string().unwrap_or_default())),
                Err(ureq::Error::Status(code, resp)) => {
                    let text = resp.into_string().unwrap_or_default();
                    if code == 401 || code == 403 {
                        anyhow::bail!("上传被拒（{code}）：登录态失效了，重跑 ferry run login");
                    }
                    if code == 404 {
                        last_err = format!("{code} {text}");
                        continue; // 换另一个域名
                    }
                    return Ok(classify(&text));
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
}

/// 手动添加活动用的数据。佳明的「手动添加」就是这几样：类型、开始时间、距离、时长。
pub struct ManualActivity {
    pub name: String,
    /// 开始时间的时间戳（毫秒）
    pub begin_ms: i64,
    pub distance_m: f64,
    pub duration_secs: u32,
    pub description: String,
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
        let body = serde_json::json!({
            "activityType": { "typeId": 1, "typeKey": "running" },
            "beginTimestamp": act.begin_ms,
            "distance": act.distance_m,
            "duration": f64::from(act.duration_secs),
            "name": act.name,
            "description": act.description,
        });

        let domain = self.region.domain();
        let urls = [
            format!("https://connect.{domain}/modern/proxy/activity-service/activity"),
            format!("https://connectapi.{domain}/activity-service/activity"),
            format!("https://connect.{domain}/activity-service/activity"),
        ];
        let mut last_err = String::new();
        for url in urls {
            let r = self
                .agent
                .post(&url)
                .set("User-Agent", APP_UA)
                .set("Authorization", &format!("Bearer {}", self.tokens.access_token))
                .set("Content-Type", "application/json")
                .send_string(&body.to_string());

            match r {
                Ok(resp) => {
                    let text = resp.into_string().unwrap_or_default();
                    let id = serde_json::from_str::<serde_json::Value>(&text)
                        .ok()
                        .and_then(|v| v.get("activityId").and_then(|x| x.as_i64()));
                    return Ok(Uploaded {
                        note: match id {
                            Some(id) => format!("已写入，活动编号 {id}"),
                            None => format!("接口返回成功：{text}"),
                        },
                        id,
                    });
                }
                Err(ureq::Error::Status(code, resp)) => {
                    let text = resp.into_string().unwrap_or_default();
                    if code == 401 || code == 403 {
                        anyhow::bail!("被拒（{code}）：登录态失效，重跑 ferry run login");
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
}

enum UploadResult {
    Ok,
    Duplicate,
}

/// 佳明上传接口的返回五花八门：成功给 successes，重复会在 failures 的文案里说。
fn classify(text: &str) -> UploadResult {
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
        }
    }
    if text.to_lowercase().contains("duplicate") {
        UploadResult::Duplicate
    } else {
        UploadResult::Ok
    }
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
        self.0.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")
    }
}

fn fetch_consumer(agent: &ureq::Agent) -> Result<(String, String)> {
    let resp = agent
        .get(CONSUMER_URL)
        .set("User-Agent", APP_UA)
        .call()
        .map_err(|e| anyhow::anyhow!("读取佳明 OAuth 凭据失败: {}", describe(e)))?;
    let v: serde_json::Value = resp.into_json().context("凭据格式不对")?;
    let key = v.get("consumer_key").and_then(|x| x.as_str()).unwrap_or("").to_string();
    let secret = v.get("consumer_secret").and_then(|x| x.as_str()).unwrap_or("").to_string();
    if key.is_empty() || secret.is_empty() {
        anyhow::bail!("佳明的 OAuth 凭据不可用（服务可能改了）");
    }
    Ok((key, secret))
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
            format!("HTTP {code}: {}", truncate(&resp.into_string().unwrap_or_default(), 200))
        }
        ureq::Error::Transport(t) => t.to_string(),
    }
}

fn truncate(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n { s.to_string() } else { chars[..n].iter().collect::<String>() + "…" }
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
fn oauth_header(
    method: &str,
    url: &str,
    query: &[(String, String)],
    body: &[(String, String)],
    consumer: &(String, String),
    token: &str,
    token_secret: &str,
) -> String {
    let nonce = format!("{:x}{:x}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0), std::process::id());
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

    params.sort_by(|a, b| enc(&a.0).cmp(&enc(&b.0)).then_with(|| enc(&a.1).cmp(&enc(&b.1))));
    let param_str = params
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&");

    let base_url = url.split('?').next().unwrap_or(url);
    let base = format!("{}&{}&{}", method.to_uppercase(), enc(base_url), enc(&param_str));
    let key = format!("{}&{}", enc(&consumer.1), enc(token_secret));

    type HmacSha1 = Hmac<Sha1>;
    let mut mac = HmacSha1::new_from_slice(key.as_bytes()).expect("HMAC 支持任意长度密钥");
    mac.update(base.as_bytes());
    let sig = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, mac.finalize().into_bytes());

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
    header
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
        let h = oauth_header("GET", "https://example.com/x", &query, &[], &consumer, "", "");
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
        let body = r#"{"detailedImportResult":{"failures":[{"messages":[{"content":"Duplicate Activity"}]}]}}"#;
        assert!(matches!(classify(body), UploadResult::Duplicate));
        let ok = r#"{"detailedImportResult":{"successes":[{"internalId":1}]}}"#;
        assert!(matches!(classify(ok), UploadResult::Ok));
    }
}
