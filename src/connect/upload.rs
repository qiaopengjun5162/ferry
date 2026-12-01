//! 上传文件：把 GPX / TCX 发过去，再判断佳明到底收没收。
//!
//! 这一层最容易自欺：202 只代表「收下了」，successes 为空也可能只是还没处理完。
//! 所以收下一律回活动列表核对，对上了才算进去。

use super::auth::describe;
use super::manual::ManualActivity;
use super::{APP_UA, Client};
use anyhow::Result;

#[derive(Debug)]
pub struct Uploaded {
    pub id: Option<i64>,
    pub note: String,
}

/// 试一个地址的结果。分三种是因为「换下一个域名」和「直接报给用户」是两件事：
/// 只有 404（这个域名没这个接口）值得往下试，其余越试越糊涂。
#[derive(Debug)]
enum Attempt {
    Done(Uploaded),
    /// 这个域名不行，换下一个
    Retry(String),
    /// 别再试了，把原因原样给用户
    Fatal(String),
}

impl Client {
    /// 往 Connect 里「手动添加活动」——不需要轨迹文件，只要有摘要。
    ///
    /// 走的是网页版手动添加时用的那个接口。非官方，佳明改版可能失效；
    /// 失败时调用方要能退回「生成清单、人手填」，所以这里把原因说清楚。
    pub fn add_manual_activity(&self, act: &ManualActivity) -> Result<Uploaded> {
        let body = act.body().to_string();
        // 环境变量在这里读，地址怎么排由 `manual_endpoints` 决定（那样才测得动）
        let urls = manual_endpoints(
            self.region.domain(),
            std::env::var("FERRY_CONNECT_BASE").ok().as_deref(),
        );

        let mut last_err = String::new();
        for url in urls {
            match self.post_manual(&url, &body, &act.description) {
                Attempt::Done(up) => return Ok(up),
                Attempt::Retry(why) => last_err = why,
                Attempt::Fatal(why) => anyhow::bail!("{why}"),
            }
        }
        anyhow::bail!("手动添加接口不可用（{last_err}），先用生成的清单在网页上填")
    }

    /// 往一个具体地址发一次。抽出来是为了能用假服务器逐种状态码地测——
    /// 401 / 403 / 404 的处理方式完全不同，可它们在正常网络下碰不到。
    fn post_manual(&self, url: &str, body: &str, description: &str) -> Attempt {
        let r = self
            .agent
            .post(url)
            .set("User-Agent", APP_UA)
            .set(
                "Authorization",
                &format!("Bearer {}", self.tokens.access_token),
            )
            .set("Accept", "application/json")
            .set("Content-Type", "application/json")
            .send_string(body);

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
                if let (Some(id), false) = (id, description.trim().is_empty())
                    && let Err(e) = self.set_description(url, id, description)
                {
                    note.push_str(&format!("（备注没写上：{e}）"));
                }
                Attempt::Done(Uploaded { note, id })
            }
            Err(ureq::Error::Status(code, resp)) => {
                let text = resp.into_string().unwrap_or_default();
                if code == 401 {
                    return Attempt::Fatal("登录态失效（401），重跑 ferry run login".into());
                }
                if code == 403 {
                    // 403 有两种来源：登录态过期，或者国区网关把这个接口挡住了。
                    // 不区分清楚就会让人一直重登，所以把两条路都说出来。
                    return Attempt::Fatal(format!(
                        "被拒（403）：可能登录态过期，也可能国区不对外开放这个接口。{}",
                        if text.contains("ForbiddenException") {
                            "（网关回的是 ForbiddenException，更像后者；照清单在网页上填更快）"
                        } else {
                            ""
                        }
                    ));
                }
                if code == 404 {
                    // 这个域名没这个接口，换下一个
                    return Attempt::Retry(format!("{code}"));
                }
                Attempt::Fatal(format!(
                    "接口不收（HTTP {code}）：{}",
                    text.chars().take(160).collect::<String>()
                ))
            }
            Err(e) => Attempt::Retry(describe(e)),
        }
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

/// 手动添加活动要依次试的地址。
///
/// `connectapi` 是 gccli / python-garminconnect 都在用的那一个；后两个只是
/// 万一佳明换域名时的退路。`override_base` 来自 `FERRY_CONNECT_BASE`——
/// **由调用方读环境**，这样「空白当没设」这条规矩可以直接测，
/// 不用在测试里改进程环境（并行跑测试时那是共同的，谁赢看运气）。
fn manual_endpoints(domain: &str, override_base: Option<&str>) -> Vec<String> {
    match override_base.map(str::trim) {
        Some(base) if !base.is_empty() => vec![format!(
            "{}/activity-service/activity",
            base.trim_end_matches('/')
        )],
        _ => vec![
            format!("https://connectapi.{domain}/activity-service/activity"),
            format!("https://connect.{domain}/modern/proxy/activity-service/activity"),
            format!("https://connect.{domain}/activity-service/activity"),
        ],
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
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text)
        && let Some(result) = v.get("detailedImportResult")
    {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connect::{Region, Tokens};
    use std::io::{Read, Write};

    fn client() -> Client {
        Client {
            tokens: Tokens {
                region: "global".into(),
                access_token: "tok".into(),
                refresh_token: None,
                expires_at: 0,
                display_name: "测试".into(),
                consumer_key: "k".into(),
                consumer_secret: "s".into(),
            },
            region: Region::Global,
            agent: ureq::AgentBuilder::new().build(),
            path: std::path::PathBuf::new(),
        }
    }

    /// 把整条请求读完（头 + 按 Content-Length 说的那一截 body）。
    ///
    /// 只读一次是错的：POST 的头和 body 常常分两个包到，读到头就回响应，
    /// 客户端还在写 body——它会把这当成被截断的回复，回执就成了空字符串。
    /// GET/DELETE 没 body 所以看不出来，POST 一试就露。
    fn read_full_request(sock: &mut std::net::TcpStream) -> String {
        sock.set_read_timeout(Some(std::time::Duration::from_millis(500)))
            .ok();
        let mut buf: Vec<u8> = Vec::new();
        let mut chunk = [0_u8; 4096];
        loop {
            match sock.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                        let want = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if buf.len() >= pos + 4 + want {
                            break;
                        }
                    }
                }
                Err(_) => break,
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    /// 只回一次响应的假服务器，返回（基址，请求行+头，服务器线程）。
    fn one_shot(status: u16, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let (base, handle) = seq_shot(vec![(status, body)]);
        (
            base,
            std::thread::spawn(move || handle.join().unwrap().remove(0)),
        )
    }

    /// 按顺序回几次响应的假服务器，把每次收到的请求行+头都记下来。
    ///
    /// 收够次数就走，但**等到超时也不傻等**：被改坏时客户端可能少发一次请求，
    /// 那会儿 accept 会一直挂着，测试进程卡死变成 timeout（退出码 3），
    /// 分不清是「抓到了」还是「自己挂了」。超时就带着已经收到的部分返回。
    fn seq_shot(
        responses: Vec<(u16, &'static str)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).ok();
        let handle = std::thread::spawn(move || {
            let mut heads = Vec::new();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            for (status, body) in responses {
                let mut sock = loop {
                    match listener.accept() {
                        Ok((s, _)) => break s,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if std::time::Instant::now() > deadline {
                                return heads;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(_) => return heads,
                    }
                };
                sock.set_nonblocking(false).ok();
                heads.push(read_full_request(&mut sock));
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes());
            }
            heads
        });
        (format!("http://{addr}"), handle)
    }

    fn url_of(base: &str) -> String {
        format!("{base}/activity-service/activity")
    }

    #[test]
    fn 假服务器的覆盖地址空白时当没设() {
        // 三个域名按顺序试：先 connectapi，退路是网页那两条
        let urls = manual_endpoints("garmin.com", None);
        assert_eq!(
            urls,
            vec![
                "https://connectapi.garmin.com/activity-service/activity".to_string(),
                "https://connect.garmin.com/modern/proxy/activity-service/activity".to_string(),
                "https://connect.garmin.com/activity-service/activity".to_string(),
            ]
        );
        assert!(manual_endpoints("garmin.cn", None)[0].contains("garmin.cn"));

        // 空串、只有空白，都等于没设（否则会去请求一个空地址）
        for blank in ["", "   ", "\n"] {
            assert_eq!(
                manual_endpoints("garmin.com", Some(blank)).len(),
                3,
                "空白不该被当成地址：{blank:?}"
            );
        }

        // 设了就只试这一个，末尾的斜杠要去掉（不然会拼出双斜杠）
        assert_eq!(
            manual_endpoints("garmin.com", Some("http://127.0.0.1:9/")),
            vec!["http://127.0.0.1:9/activity-service/activity".to_string()]
        );
        assert_eq!(
            manual_endpoints("garmin.com", Some("  http://127.0.0.1:9  ")),
            vec!["http://127.0.0.1:9/activity-service/activity".to_string()]
        );
    }

    #[test]
    fn 成功回执里带编号就报编号() {
        let (base, handle) = one_shot(200, r#"{"activityId":667520489}"#);
        let got = client().post_manual(&url_of(&base), "{}", "");

        match got {
            Attempt::Done(up) => {
                assert_eq!(up.id, Some(667520489));
                assert!(up.note.contains("667520489"), "{}", up.note);
            }
            other => panic!("200 该算成功：{other:?}"),
        }
        let head = handle.join().unwrap();
        assert!(
            head.starts_with("POST /activity-service/activity "),
            "{head}"
        );
        assert!(head.contains("Bearer tok"), "要带登录态：{head}");
    }

    #[test]
    fn 成功但没编号时把原文摘要说出来() {
        let (base, _h) = one_shot(200, r#"{"whatever":"ok"}"#);
        match client().post_manual(&url_of(&base), "{}", "") {
            Attempt::Done(up) => {
                assert_eq!(up.id, None);
                assert!(up.note.contains("接口返回成功"), "{}", up.note);
                assert!(up.note.contains("whatever"), "要让人看到原文：{}", up.note);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn 只有备注非空时才补一次写入() {
        // 建活动的接口不收 description，得再 PUT 一次活动本体
        let (base, handle) = seq_shot(vec![(200, r#"{"activityId":667520489}"#), (200, "{}")]);
        match client().post_manual(&url_of(&base), "{}", "  早上跑的  ") {
            Attempt::Done(up) => {
                assert_eq!(up.id, Some(667520489));
                assert!(!up.note.contains("备注"), "补写成功就别多嘴：{}", up.note);
            }
            other => panic!("{other:?}"),
        }
        let heads = handle.join().unwrap();
        assert_eq!(heads.len(), 2, "成功之后要再发一次补备注：{heads:?}");
        assert!(
            heads[1].starts_with("PUT /activity-service/activity/667520489 "),
            "补写打的是活动本体：{}",
            heads[1]
        );
        assert!(
            heads[1].contains("早上跑的"),
            "备注原文要发出去：{}",
            heads[1]
        );
    }

    #[test]
    fn 备注没写上不算写入失败() {
        let (base, _h) = seq_shot(vec![(200, r#"{"activityId":667520489}"#), (500, "nope")]);
        match client().post_manual(&url_of(&base), "{}", "早上跑的") {
            Attempt::Done(up) => {
                assert_eq!(up.id, Some(667520489), "活动本身写进去了");
                assert!(
                    up.note.contains("备注没写上") && up.note.contains("500"),
                    "备注失败要单独提一句，不能说整个失败：{}",
                    up.note
                );
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn 备注是空白就不额外发请求() {
        let (base, handle) = seq_shot(vec![(200, r#"{"activityId":1}"#)]);
        match client().post_manual(&url_of(&base), "{}", "   ") {
            Attempt::Done(up) => assert!(!up.note.contains("备注"), "{}", up.note),
            other => panic!("{other:?}"),
        }
        assert_eq!(handle.join().unwrap().len(), 1, "空白备注不该多发一次");
    }

    #[test]
    fn 登录态失效直接让人重登不再往下试() {
        let (base, _h) = one_shot(401, "{}");
        match client().post_manual(&url_of(&base), "{}", "") {
            Attempt::Fatal(why) => assert!(why.contains("ferry run login"), "{why}"),
            other => panic!("401 该直接停：{other:?}"),
        }
    }

    #[test]
    fn 被拒403要把两种可能都说出来() {
        let (base, _h) = one_shot(403, r#"{"errorMessage":"ForbiddenException"}"#);
        match client().post_manual(&url_of(&base), "{}", "") {
            Attempt::Fatal(why) => {
                assert!(why.contains("403"), "{why}");
                assert!(
                    why.contains("ForbiddenException"),
                    "要指出更像国区网关：{why}"
                );
                assert!(why.contains("网页"), "得给个能走通的下一步：{why}");
            }
            other => panic!("{other:?}"),
        }

        // 没带这个关键词就别乱猜，只说两种可能
        let (base, _h) = one_shot(403, r#"{"errorMessage":"expired"}"#);
        match client().post_manual(&url_of(&base), "{}", "") {
            Attempt::Fatal(why) => assert!(!why.contains("ForbiddenException"), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn 找不到接口就换下一个域名() {
        let (base, _h) = one_shot(404, "{}");
        match client().post_manual(&url_of(&base), "{}", "") {
            Attempt::Retry(why) => assert_eq!(why, "404"),
            other => panic!("404 只该换域名，不该直接失败：{other:?}"),
        }
    }

    #[test]
    fn 别的状态码原样报给用户() {
        let (base, _h) = one_shot(500, "boom");
        match client().post_manual(&url_of(&base), "{}", "") {
            Attempt::Fatal(why) => {
                assert!(why.contains("HTTP 500"), "{why}");
                assert!(why.contains("boom"), "回执要带上：{why}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn 连不上时换域名而不是说成功() {
        // 关掉的端口：连接直接失败
        match client().post_manual("http://127.0.0.1:1/activity-service/activity", "{}", "") {
            Attempt::Retry(_) => {}
            other => panic!("连不上该换下一个域名：{other:?}"),
        }
    }
}
