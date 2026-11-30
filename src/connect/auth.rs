//! 登录与令牌：DI OAuth 换票、refresh 续期、那串「我是安卓 App」的请求头。
//!
//! 佳明的 refresh_token 是轮换的——续一次旧的立刻作废，所以续期结果必须落盘。

use super::APP_UA;
use anyhow::{Context, Result};
use hmac::{Hmac, Mac};
use sha1::Sha1;

#[derive(Default)]
pub(crate) struct CookieJar(Vec<(String, String)>);

impl CookieJar {
    pub(crate) fn absorb(&mut self, resp: &ureq::Response) {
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

    pub(crate) fn header(&self) -> String {
        self.0
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// 换 token 用的 App 身份。DI 端点要 Basic 认证，用户名是 client_id、密码空。
pub(crate) const DI_CLIENT_ID: &str = "GARMIN_CONNECT_MOBILE_ANDROID_DI_2025Q2";
pub(crate) const DI_UA: &str = "GCM-Android-5.23";
pub(crate) const DI_UA_FULL: &str = "com.garmin.android.apps.connectmobile/5.23; ; Google/sdk_gphone64_arm64/google; Android/33; Dalvik/2.1.0";

/// 服务票据换 Bearer token，返回 (access, refresh, expires_in)。
///
/// 佳明 App 现在走 DI 直换；老的「OAuth1 预授权 → OAuth2」还留着当退路。
/// 票据是一次性的：先试的那条一旦把它用掉，后试的失败是正常的。
pub(crate) fn exchange_ticket(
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
pub(crate) fn with_di_headers(req: ureq::Request) -> ureq::Request {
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
pub(crate) fn refresh_access(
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
pub(crate) fn di_exchange(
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
pub(crate) fn legacy_exchange(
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

pub(crate) fn read_json(
    r: std::result::Result<ureq::Response, ureq::Error>,
) -> Result<serde_json::Value> {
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

pub(crate) fn describe(e: ureq::Error) -> String {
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

pub(crate) fn truncate(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        s.to_string()
    } else {
        chars[..n].iter().collect::<String>() + "…"
    }
}

pub(crate) fn prompt_line(prompt: &str) -> Result<String> {
    use std::io::Write;
    print!("{prompt}");
    std::io::stdout().flush().ok();
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(s.trim().to_string())
}

pub(crate) fn form_encode(params: &[(String, String)]) -> String {
    params
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect::<Vec<_>>()
        .join("&")
}

pub(crate) fn parse_kv(s: &str) -> std::collections::HashMap<String, String> {
    s.trim()
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (dec(k), dec(v)))
        .collect()
}

/// RFC 3986 百分号编码（OAuth1 签名要求只保留 unreserved 字符）。
pub(crate) fn enc(s: &str) -> String {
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

pub(crate) fn dec(s: &str) -> String {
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
pub(crate) fn oauth_header(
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
