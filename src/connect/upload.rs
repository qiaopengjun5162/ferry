//! 上传文件：把 GPX / TCX 发过去，再判断佳明到底收没收。
//!
//! 这一层最容易自欺：202 只代表「收下了」，successes 为空也可能只是还没处理完。
//! 所以收下一律回活动列表核对，对上了才算进去。

use super::auth::describe;
use super::manual::ManualActivity;
use super::{APP_UA, Client};
use anyhow::Result;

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
pub(crate) fn id_from(text: &str) -> Option<i64> {
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    match v.get("activityId") {
        Some(serde_json::Value::Number(n)) => n.as_i64(),
        Some(serde_json::Value::String(s)) => s.parse().ok(),
        _ => None,
    }
}

#[derive(Debug)]
pub(crate) enum UploadResult {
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
pub(crate) fn classify(status: u16, text: &str) -> UploadResult {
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
