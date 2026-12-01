pub(crate) use super::*;

mod basics {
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
    ///
    /// accept 用了非阻塞 + 截止时间：代码被改坏时可能一次请求都不发，
    /// 傻等会让测试挂成 timeout（退出码 3），分不清「抓到了」还是「自己挂了」。
    fn fake_server(
        responses: Vec<(u16, String)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).ok();
        let handle = std::thread::spawn(move || {
            let mut seen = Vec::new();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            for (status, body) in responses {
                let mut sock = loop {
                    match listener.accept() {
                        Ok((s, _)) => break s,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if std::time::Instant::now() > deadline {
                                return seen;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(5));
                        }
                        Err(_) => return seen,
                    }
                };
                sock.set_nonblocking(false).ok();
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
mod ledger_tests {
    use super::*;
    use crate::activity::RunRecord;
    use chrono::{Local, TimeZone};

    fn local_dt(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> chrono::NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(y, mo, d)
            .unwrap()
            .and_hms_opt(h, mi, 0)
            .unwrap()
    }

    /// 账本里的那一笔（存的是 UTC 秒）
    fn rec(local: chrono::NaiveDateTime, dist: u32, dur: u32) -> RunRecord {
        RunRecord {
            start: Local
                .from_local_datetime(&local)
                .single()
                .unwrap()
                .timestamp(),
            duration: dur,
            distance: dist,
            channel: "connect".into(),
            name: "run.tcx".into(),
            at: 0,
        }
    }

    /// 账号里那一条（佳明给的是本地时间字符串）
    fn db(local: chrono::NaiveDateTime, dist: f64, dur: f64, id: i64) -> crate::personal::Activity {
        crate::personal::Activity {
            id,
            name: "杭州市 跑步".into(),
            distance_m: dist,
            duration_secs: dur,
            type_key: "running".into(),
            start_local: local.format("%Y-%m-%d %H:%M:%S").to_string(),
        }
    }

    /// 账本存 UTC 秒、佳明给本地时间字符串——两边折到同一个口径才谈得上比对。
    #[test]
    fn 账本里那一笔要能认出账号里同一条() {
        let start = local_dt(2026, 11, 29, 7, 10);
        // 表中 1111 米 / 600 秒，佳明给 1111.9 米 / 600 秒：同一条
        assert!(ledger_matches(
            &rec(start, 1111, 600),
            &db(start, 1111.9, 600.0, 667520585)
        ));

        let other_hour = db(local_dt(2026, 11, 29, 9, 10), 1111.9, 600.0, 2);
        assert!(
            !ledger_matches(&rec(start, 1111, 600), &other_hour),
            "差两小时不是同一趟"
        );

        let other_day = db(local_dt(2026, 11, 28, 7, 10), 1111.9, 600.0, 3);
        assert!(
            !ledger_matches(&rec(start, 1111, 600), &other_day),
            "差一天不是同一趟"
        );

        let other_dist = db(start, 5111.9, 600.0, 4);
        assert!(
            !ledger_matches(&rec(start, 1111, 600), &other_dist),
            "距离差 4 公里不能算"
        );

        let other_dur = db(start, 1111.9, 3600.0, 5);
        assert!(
            !ledger_matches(&rec(start, 1111, 600), &other_dur),
            "时长差一小时不能算"
        );
    }

    /// 佳明哪天换了时间格式，宁可说「账本里没有」，也不要瞎认一条出来。
    #[test]
    fn 读不懂的时间不硬猜() {
        let rec = rec(local_dt(2026, 11, 29, 7, 10), 1111, 600);
        for bad in ["", "??", "2026-11-29", "2026/11/29 07:10:00"] {
            let a = crate::personal::Activity {
                id: 9,
                name: "x".into(),
                distance_m: 1111.9,
                duration_secs: 600.0,
                type_key: "running".into(),
                start_local: bad.to_string(),
            };
            assert!(!ledger_matches(&rec, &a), "读不懂的时间不该算对上：{bad}");
        }
    }
}

/// 读详情、删记录：登录态失效和「编号找不到」给的下一步完全不同，
/// 不能都甩一句「失败了」。
mod records_tests {
    use super::*;

    /// 一个只回一次就收工的假服务器。
    fn serve(status: u16, body: &str) -> String {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let body = body.to_string();
        std::thread::spawn(move || {
            if let Ok((mut sock, _)) = listener.accept() {
                let mut buf = [0_u8; 4096];
                let _ = sock.read(&mut buf);
                let reason = match status {
                    401 => "Unauthorized",
                    403 => "Forbidden",
                    404 => "Not Found",
                    _ => "OK",
                };
                let resp = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes());
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn 时刻要按小时分钟折成秒() {
        assert_eq!(clock_secs("07:10"), Some(7 * 3600 + 10 * 60));
        assert_eq!(clock_secs("00:00"), Some(0));
        assert_eq!(clock_secs("23:59"), Some(23 * 3600 + 59 * 60));
        assert_eq!(clock_secs("7:1"), Some(7 * 3600 + 60), "少写 0 也要认");
        for bad in ["", "--:--", "07-10", "07:xx"] {
            assert_eq!(clock_secs(bad), None, "看不懂的时刻不该硬算出个数：{bad}");
        }
    }

    #[test]
    fn 短记录不算真实跑步() {
        let card = |dist: f64, dur: f64| ActivityCard {
            id: 1,
            name: "杭州市 跑步".into(),
            start_local: "2026-11-29 07:10:00".into(),
            distance_m: dist,
            duration_secs: dur,
            raw: serde_json::Value::Null,
        };
        assert!(
            card(3000.0, 900.0).looks_like_real_run(),
            "刚好 3 公里、15 分钟就算"
        );
        assert!(!card(2999.0, 900.0).looks_like_real_run(), "差 1 米也不算");
        assert!(!card(3000.0, 899.0).looks_like_real_run(), "差 1 秒也不算");
    }

    #[test]
    fn 读活动时登录态失效要说去重登() {
        let base = serve(401, "");
        let agent = ureq::AgentBuilder::new().build();
        let e = fetch_activity(&agent, &base, "tok", 1)
            .unwrap_err()
            .to_string();
        assert!(e.contains("401"), "要说清是登录态的问题：{e}");
        assert!(e.contains("ferry run login"), "要给出下一条命令：{e}");
    }

    #[test]
    fn 读活动时找不到就说编号抄错了() {
        let base = serve(404, "");
        let agent = ureq::AgentBuilder::new().build();
        let e = fetch_activity(&agent, &base, "tok", 1)
            .unwrap_err()
            .to_string();
        assert!(e.contains("找不到"), "{e}");
        assert!(
            !e.contains("ferry run login"),
            "别把「编号错了」说成「登录过期」：{e}"
        );
    }

    /// 403 也是「登录态不认」，和 401 一样要指向重登。
    #[test]
    fn 读活动时权限被拒也算登录态问题() {
        let base = serve(403, "");
        let agent = ureq::AgentBuilder::new().build();
        let e = fetch_activity(&agent, &base, "tok", 1)
            .unwrap_err()
            .to_string();
        assert!(e.contains("ferry run login"), "{e}");
    }

    /// 服务器 500 不是登录态的问题，别把人赶去重登。
    #[test]
    fn 读活动时服务器出错不要甩给登录态() {
        let base = serve(500, "");
        let agent = ureq::AgentBuilder::new().build();
        let e = fetch_activity(&agent, &base, "tok", 1)
            .unwrap_err()
            .to_string();
        assert!(e.contains("500"), "{e}");
        assert!(!e.contains("登录态"), "500 和登录过期是两回事：{e}");
    }

    #[test]
    fn 删活动时登录态失效要说去重登() {
        let base = serve(403, "");
        let agent = ureq::AgentBuilder::new().build();
        let e = erase_activity(&agent, &base, "tok", 1)
            .unwrap_err()
            .to_string();
        assert!(e.contains("403"), "{e}");
        assert!(e.contains("ferry run login"), "{e}");
    }

    #[test]
    fn 删活动时本来就不在要分开说() {
        let base = serve(404, "");
        let agent = ureq::AgentBuilder::new().build();
        let e = erase_activity(&agent, &base, "tok", 1)
            .unwrap_err()
            .to_string();
        assert!(e.contains("本来就不在"), "{e}");
        assert!(!e.contains("ferry run login"), "{e}");
    }

    /// 服务器 500 不是登录态的问题——重登解决不了，只会让人白跑一趟。
    #[test]
    fn 删活动时服务器出错不要甩给登录态() {
        let base = serve(500, "");
        let agent = ureq::AgentBuilder::new().build();
        let e = erase_activity(&agent, &base, "tok", 1)
            .unwrap_err()
            .to_string();
        assert!(e.contains("500"), "{e}");
        assert!(!e.contains("登录态"), "{e}");
    }
}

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

    /// 容差是闭区间：恰好卡在边界上还算同一场，多一秒就不算。
    /// 这几个边界以前没有测试钉住，变异测试里「>` 改 `>=`」「2% 改 +2」全漏了。
    #[test]
    fn 容差边界是闭区间() {
        let start = local_dt(2026, 11, 30, 6, 0);
        let a = act(start, 3000.0, 1800);

        // 开始时刻：差整 2 分钟还算（佳明只给到分钟，秒级不参与比较），差 3 分钟不算
        let edge = db(local_dt(2026, 11, 30, 6, 2), 3000.0, 1800.0, 1);
        assert!(same_run(&edge, &a), "差整 2 分钟应该算同一场");
        let over = db(local_dt(2026, 11, 30, 6, 3), 3000.0, 1800.0, 2);
        assert!(!same_run(&over, &a), "差 3 分钟就不能算了");

        // 距离：3000 米时容差是 60 米，差 61 米不算
        let far = db(start, 3061.0, 1800.0, 3);
        assert!(!same_run(&far, &a), "超出 2% 就不能算");

        // 距离：1000 米时 2% 只有 20 米，兜底取 50 米——正好差 50 米还算，
        // 差 51 米就不算。这条边界以前没人测，`>` 改成 `>=` 照样绿。
        let small = act(start, 1000.0, 1800);
        let small_edge = db(start, 1050.0, 1800.0, 6);
        assert!(same_run(&small_edge, &small), "正好 50 米还算同一场");
        let small_over = db(start, 1051.0, 1800.0, 7);
        assert!(!same_run(&small_over, &small), "多 1 米就不算");

        // 时长：差 2 分钟整还算，多 1 秒不算
        let dur_edge = db(start, 3000.0, 1920.0, 4);
        assert!(same_run(&dur_edge, &a), "时长差整 2 分钟应该算同一场");
        let dur_over = db(start, 3000.0, 1921.0, 5);
        assert!(!same_run(&dur_over, &a), "时长差 2 分 1 秒就不能算了");
    }

    /// `startDate` 前后各留一天：佳明按日期筛列表，边界那天的活动
    /// 容易落在窗口外。这里把请求里的日期抓下来钉住——改坏 `-`/`+`
    /// 会去查一个空窗口，用户看到的却是「没查到」。
    #[test]
    fn 核对窗口前后各留一天() {
        use std::sync::{Arc, Mutex};

        let seen = Arc::new(Mutex::new(String::new()));
        let sink = seen.clone();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 8192];
            let n = sock.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            if let Some(line) = head.lines().next() {
                *sink.lock().unwrap() = line.to_string();
            }
            let body = "[]";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes());
        });

        let start = local_dt(2026, 11, 30, 6, 0);
        let a = act(start, 5000.0, 1800);
        let agent = ureq::AgentBuilder::new().build();
        let base = format!("http://{addr}");
        let _ = confirm_uploaded(&agent, &base, "tok", &[a], 1, std::time::Duration::ZERO);

        let line = seen.lock().unwrap().clone();
        assert!(
            line.contains("startDate=2026-11-29"),
            "窗口要往前留一天：{line}"
        );
        assert!(
            line.contains("endDate=2026-12-01"),
            "窗口要往后留一天：{line}"
        );
    }

    /// 列表里混着一条不相干的活动时，不要「找到一条没用过的」就硬算成对上了。
    /// 以前 `!used.contains && same_run` 里的 `&&` 改成 `||` 没有任何测试会叫。
    #[test]
    fn 不相干的活动不能顶替没查到的那一场() {
        let start = local_dt(2026, 11, 30, 6, 0);
        let mine = act(start, 5000.0, 1800);
        let other = act(local_dt(2026, 11, 30, 18, 0), 4321.0, 1500);
        let body = serde_json::json!([
            {
                "activityId": 667520585,
                "activityName": "杭州市 跑步",
                "distance": 5000.0,
                "duration": 1800.0,
                "startTimeLocal": start.format("%Y-%m-%d %H:%M:%S").to_string(),
                "activityType": {"typeId": 1, "typeKey": "running"}
            },
            {
                "activityId": 667618426,
                "activityName": "杭州市 - 基础训练",
                "distance": 4557.0,
                "duration": 3269.0,
                "startTimeLocal": "2026-11-30 10:30:00",
                "activityType": {"typeId": 1, "typeKey": "running"}
            }
        ])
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
        let conf = confirm_uploaded(
            &agent,
            &base,
            "tok",
            &[mine, other],
            1,
            std::time::Duration::ZERO,
        )
        .unwrap();

        assert_eq!(conf.hits, vec![(0, 667520585)], "只该认到对上号的那一场");
        assert_eq!(conf.missing, vec![1], "没查到的那场要老实说没查到");
    }

    /// 账本里那一笔要能认出账号里同一条（正反两个方向都验一遍）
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

/// 登录链里那几个纯函数：解码、截断、签名参数、回执解析。
/// 它们出错的表现都是「佳明回 401 / 说看不懂」——没有一句人话，
/// 所以只能靠断言钉住输入输出。
#[cfg(test)]
mod auth_helpers {
    use super::*;
    use std::io::{Read, Write};

    /// 把整条请求读完（头 + 按 Content-Length 说的那截 body）：
    /// POST 的头和 body 常分两个包到，读一次就回响应会被客户端当成截断。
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

    /// 按顺序回几次响应的假服务器；accept 带截止时间，免得被改坏时代码
    /// 少发一次请求就把测试挂成 timeout。
    pub(super) fn seq_shot(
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
                    "HTTP/1.1 {status} X\r\nContent-Type: text/html\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes());
            }
            heads
        });
        (format!("http://{addr}"), handle)
    }

    fn one_shot(status: u16, body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let (base, handle) = seq_shot(vec![(status, body)]);
        (
            base,
            std::thread::spawn(move || handle.join().unwrap().remove(0)),
        )
    }

    #[test]
    fn 只收有用的cookie并把同名的换掉() {
        assert_eq!(
            cookie_pair("GARMIN-SSO=abc123; Path=/; Secure; HttpOnly"),
            Some(("GARMIN-SSO".to_string(), "abc123".to_string()))
        );
        assert_eq!(
            cookie_pair("  NAME = v  "),
            Some(("NAME".to_string(), "v".to_string())),
            "名字两边的空白要剪掉"
        );
        // 这三种要么没用，要么会把好的覆盖掉
        assert_eq!(cookie_pair("no-equals"), None);
        assert_eq!(cookie_pair("=only-value"), None, "名字空的不收");
        assert_eq!(
            cookie_pair("GARMIN-SSO-EXPIRED=yes"),
            None,
            "expired 是佳明的失效标记，收进来会把有效会话顶掉"
        );
        assert_eq!(cookie_pair("X-Expired=y"), None, "大小写不敏感");
        assert_eq!(cookie_pair(""), None);

        // 同名的后来者覆盖前面的，顺序按最后一次出现
        let mut jar = CookieJar::default();
        jar.0.push(("A".to_string(), "1".to_string()));
        jar.0.push(("B".to_string(), "2".to_string()));
        jar.0.retain(|(name, _)| name != "A");
        jar.0.push(("A".to_string(), "3".to_string()));
        assert_eq!(jar.header(), "B=2; A=3");
    }

    /// 假服务器回一组 Set-Cookie，用来喂 `absorb`。
    /// `absorb` 收的是 `ureq::Response`，只有真发一次请求才拿得到。
    fn with_cookies(cookies: &'static [&'static str]) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 4096];
            let _ = sock.read(&mut buf); // GET 没有 body，读一次就够
            let mut head = String::from(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\
                 Content-Length: 0\r\nConnection: close\r\n",
            );
            for c in cookies {
                head.push_str(&format!("Set-Cookie: {c}\r\n"));
            }
            head.push_str("\r\n");
            let _ = sock.write_all(head.as_bytes());
        });
        format!("http://{addr}")
    }

    /// 收纳响应里的 cookie：同名的以最后一次为准，expired 标记不许进罐子。
    ///
    /// 这段逻辑以前没有测试。`retain` 里的 `!=` 改成 `==` 会留下同名那条、
    /// 把其余全清掉——表现是登录时佳明一直说会话无效，什么都查不出来。
    #[test]
    fn 收纳响应里的cookie同名的以最后一次为准() {
        let agent = ureq::AgentBuilder::new().build();
        let mut jar = CookieJar::default();

        let a = with_cookies(&["GARMIN-SSO=old; Path=/", "SESSION=keep; Path=/"]);
        let first = agent.get(&a).call().unwrap();
        jar.absorb(&first);
        assert_eq!(jar.header(), "GARMIN-SSO=old; SESSION=keep");

        let b = with_cookies(&["GARMIN-SSO=new; Path=/"]);
        let second = agent.get(&b).call().unwrap();
        jar.absorb(&second);
        assert_eq!(
            jar.header(),
            "SESSION=keep; GARMIN-SSO=new",
            "同名只留最后一条"
        );

        let c = with_cookies(&["GARMIN-SSO-EXPIRED=1; Path=/"]);
        let third = agent.get(&c).call().unwrap();
        jar.absorb(&third);
        assert_eq!(
            jar.header(),
            "SESSION=keep; GARMIN-SSO=new",
            "expired 是失效标记，收进来反而顶掉有效会话"
        );
    }

    #[test]
    fn cookie头按名字值拼起来没有多余的逗号() {
        let mut jar = CookieJar::default();
        assert_eq!(jar.header(), "", "空罐子发空串，不是分号");
        jar.0.push(("A".to_string(), "1".to_string()));
        jar.0.push(("B".to_string(), "2".to_string()));
        assert_eq!(jar.header(), "A=1; B=2");
    }

    #[test]
    fn 表单编码要按rfc3986() {
        assert_eq!(
            form_encode(&[
                ("a b".to_string(), "c&d".to_string()),
                ("k".to_string(), "中".to_string()),
            ]),
            "a%20b=c%26d&k=%E4%B8%AD"
        );
        assert_eq!(form_encode(&[]), "", "没有参数就是空串");
    }

    #[test]
    fn 命令行提问会去掉首尾空白() {
        // 用户手打的东西前后常带空格；只敲回车等于没填
        assert_eq!(
            prompt_line("", &b"  \xe5\xbc\xa0\xe4\xb8\x89  \n"[..]).unwrap(),
            "张三"
        );
        assert_eq!(prompt_line("", &b"\n"[..]).unwrap(), "");
        assert_eq!(
            prompt_line("", &b"abc"[..]).unwrap(),
            "abc",
            "没有换行也照收"
        );
    }

    #[test]
    fn 百分号解码只认完整的两位十六进制() {
        assert_eq!(dec("a%20b"), "a b");
        assert_eq!(dec("%E9%80%94"), "途");
        assert_eq!(dec("%41%42"), "AB");
        assert_eq!(dec(""), "");
        // 不完整、非十六进制、结尾孤零零一个 %：原样留着，别吞字符
        assert_eq!(dec("%4"), "%4", "只有一位就别乱解");
        assert_eq!(dec("100%"), "100%");
        assert_eq!(dec("%zz"), "%zz");
    }

    #[test]
    fn 截断按字符算不按字节算() {
        assert_eq!(truncate("abc", 5), "abc", "够短就原样");
        assert_eq!(truncate("abcde", 5), "abcde", "正好到上限不截");
        assert_eq!(truncate("abcdef", 5), "abcde…");
        // 一个汉字三字节：按字节截会切出半个字，浏览器/终端会显示乱码
        assert_eq!(truncate("一二三四", 2), "一二…");
        assert_eq!(truncate("一二", 2), "一二");
    }

    #[test]
    fn 没有令牌时签名参数里不许出现空的oauth_token() {
        let p = oauth_params("ck", "n1", "1700000000", "", &[], &[]);
        assert_eq!(p.len(), 5, "五项公共参数，不多也不少");
        assert!(!p.iter().any(|(k, _)| k == "oauth_token"), "{p:?}");
        assert_eq!(p[0].0, "oauth_consumer_key");
        assert_eq!(p[4].0, "oauth_version");

        let p = oauth_params("ck", "n1", "1700000000", "tok", &[], &[]);
        assert_eq!(p.len(), 6);
        assert!(p.iter().any(|(k, v)| k == "oauth_token" && v == "tok"));
    }

    #[test]
    fn 签名参数按键再按值排序() {
        let query = vec![
            ("b".to_string(), "2".to_string()),
            ("a".to_string(), "9".to_string()),
            ("a".to_string(), "1".to_string()),
        ];
        let p = oauth_params("ck", "n", "1", "", &query, &[("a".into(), "0".into())]);
        let keys: Vec<(&str, &str)> = p.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(
            &keys[..4],
            &[("a", "0"), ("a", "1"), ("a", "9"), ("b", "2")],
            "同一个键按值排，跨键按编码后的键排：{keys:?}"
        );
    }

    #[test]
    fn 签名基串里地址的query不能重复算一次() {
        let p = oauth_params("ck", "n", "1", "", &[("q".into(), "中 文".into())], &[]);
        let base = signature_base(
            "get",
            "https://connectapi.garmin.com/oauth-service/oauth/preauthorized?q=1",
            &p,
        );
        assert!(
            base.starts_with(
                "GET&https%3A%2F%2Fconnectapi.garmin.com%2Foauth-service%2Foauth%2Fpreauthorized&"
            ),
            "方法要大写、地址要去掉 query 再编码：{base}"
        );
        // 参数串是「先各自编码拼起来，再整体编码一次」，所以这里是双重编码
        let param_str = p
            .iter()
            .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
            .collect::<Vec<_>>()
            .join("&");
        assert!(param_str.contains("q=%E4%B8%AD%20%E6%96%87"), "{param_str}");
        assert_eq!(
            base,
            format!(
                "GET&{}&{}",
                enc("https://connectapi.garmin.com/oauth-service/oauth/preauthorized"),
                enc(&param_str)
            ),
            "基串只有三段：方法 & 地址 & 参数串"
        );
        assert!(!base.contains("q=1"), "地址里的 query 不该再算一遍：{base}");
    }

    #[test]
    fn 没有令牌时头里也不写oauth_token() {
        let consumer = ("key".to_string(), "secret".to_string());
        let h = oauth_header("GET", "https://example.com/x", &[], &[], &consumer, "", "").unwrap();
        assert!(!h.contains("oauth_token"), "没令牌就别写这个字段：{h}");

        let h = oauth_header(
            "GET",
            "https://example.com/x",
            &[],
            &[],
            &consumer,
            "tok",
            "sec",
        )
        .unwrap();
        assert!(h.contains("oauth_token=\"tok\""), "{h}");
    }

    #[test]
    fn 回执不是json时要说清楚看到了什么() {
        let (base, handle) = one_shot(200, "<html>请先登录</html>");
        let agent = ureq::AgentBuilder::new().build();
        let err = read_json(agent.get(&format!("{base}/x")).call())
            .unwrap_err()
            .to_string();
        assert!(err.contains("不是 JSON"), "{err}");
        assert!(
            err.contains("<html>"),
            "要带原文片段，否则没法判断是登录页还是改版：{err}"
        );
        let head = handle.join().unwrap();
        assert!(head.starts_with("GET /x "), "{head}");
    }

    #[test]
    fn http错误要把状态码和回执都带上() {
        let (base, _h) = one_shot(500, "boom");
        let agent = ureq::AgentBuilder::new().build();
        let err = read_json(agent.get(&format!("{base}/x")).call())
            .unwrap_err()
            .to_string();
        assert!(err.contains("HTTP 500"), "{err}");
        assert!(err.contains("boom"), "回执内容要透出来：{err}");
    }
}

/// 换令牌那条链：DI 直换、老路 OAuth1、续期。
/// 这几步出错的表现都是「佳明回 401 / 空 JSON」，用户看到的就是登录失败，
/// 分不清是哪个环节——所以拿假服务器把每一段单独跑一遍。
#[cfg(test)]
mod auth_flow {
    use super::auth_helpers::seq_shot;
    use super::*;

    fn agent() -> ureq::Agent {
        ureq::AgentBuilder::new().build()
    }

    /// 只让 diauth 指到假服务器；connectapi 指一个关着的端口（老路必然连不上）。
    fn only_di(base: &str) -> AuthBases {
        AuthBases {
            diauth: base.to_string(),
            connectapi: "http://127.0.0.1:1".to_string(),
        }
    }

    #[test]
    fn di换票成功就拿到access和refresh() {
        let (base, handle) = seq_shot(vec![(
            200,
            r#"{"access_token":"A1","refresh_token":"R1","expires_in":3600}"#,
        )]);
        let (access, refresh, expires) = di_exchange(
            &agent(),
            &only_di(&base),
            "TICKET-1",
            "https://sso.garmin.com/sso/embed",
        )
        .unwrap();

        assert_eq!(access, "A1");
        assert_eq!(refresh, Some("R1".to_string()));
        assert_eq!(expires, 3600);

        let head = handle.join().unwrap().remove(0);
        assert!(
            head.starts_with("POST /di-oauth2-service/oauth/token "),
            "{head}"
        );
        // 表单字段：票据、grant_type、service_url 都得发出去
        assert!(head.contains("service_ticket=TICKET-1"), "{head}");
        assert!(
            head.contains("grant_type=https%3A%2F%2Fconnectapi.garmin.com"),
            "grant_type 是佳明写死的常量：{head}"
        );
        // 「我是安卓 App」那一串头缺一个就可能被拒
        assert!(head.contains("X-Garmin-Client-Platform: Android"), "{head}");
        assert!(head.contains("Authorization: Basic "), "{head}");
    }

    #[test]
    fn di没给access_token要说清楚是这个环节() {
        let (base, _h) = seq_shot(vec![(200, r#"{"refresh_token":"R1"}"#)]);
        let err = di_exchange(&agent(), &only_di(&base), "T", "https://sso")
            .unwrap_err()
            .to_string();
        assert!(err.contains("DI 没返回 access_token"), "{err}");
        assert!(err.contains("access_token"), "要指出缺的是哪个字段：{err}");
    }

    #[test]
    fn di失败时退回老路并把老路的结果带回来() {
        // 第一次（DI）500，第二次（预授权）给 OAuth1 票据，第三次（换 token）给 access
        let (base, handle) = seq_shot(vec![
            (500, r#"{"error":"boom"}"#),
            (200, "oauth_token=OT&oauth_token_secret=OS"),
            (
                200,
                r#"{"access_token":"A2","refresh_token":"R2","expires_in":1800}"#,
            ),
        ]);
        let bases = AuthBases {
            diauth: base.clone(),
            connectapi: base,
        };
        let consumer = ("ck".to_string(), "cs".to_string());
        let (access, refresh, expires) = exchange_ticket(
            &agent(),
            &bases,
            "TICKET-2",
            "https://sso.garmin.com/sso/embed",
            &consumer,
            "SESSION=1",
        )
        .unwrap();

        assert_eq!(access, "A2", "DI 不行就走老路");
        assert_eq!(refresh, Some("R2".to_string()));
        assert_eq!(expires, 1800);

        let heads = handle.join().unwrap();
        assert_eq!(heads.len(), 3, "三次请求：DI、预授权、换 token：{heads:?}");
        assert!(
            heads[1].starts_with("GET /oauth-service/oauth/preauthorized?"),
            "{}",
            heads[1]
        );
        assert!(heads[1].contains("ticket=TICKET-2"), "{}", heads[1]);
        assert!(
            heads[1].contains("Cookie: SESSION=1"),
            "登录态要带上：{}",
            heads[1]
        );
        assert!(
            heads[2].starts_with("POST /oauth-service/oauth/exchange/user/2.0 "),
            "{}",
            heads[2]
        );
    }

    #[test]
    fn 两条路都失败时把两条原因都摆出来() {
        // DI 500；老路第一次就 500（预授权没成）
        let (base, _h) = seq_shot(vec![(500, "di-down"), (500, "legacy-down")]);
        let bases = AuthBases {
            diauth: base.clone(),
            connectapi: base,
        };
        let consumer = ("ck".to_string(), "cs".to_string());
        let err = exchange_ticket(&agent(), &bases, "T", "https://sso", &consumer, "")
            .unwrap_err()
            .to_string();

        assert!(err.contains("DI 直换"), "要说清第一条怎么失败：{err}");
        assert!(err.contains("老路"), "也要说清第二条：{err}");
        assert!(
            err.contains("票据只能用一次"),
            "最坑的是第一句话把票据用掉，得提醒：{err}"
        );
    }

    #[test]
    fn 续期拿到新的refresh要一起返回() {
        // 佳明的 refresh token 是轮换的：续一次旧的立刻作废，必须存回新的
        let (base, handle) = seq_shot(vec![(
            200,
            r#"{"access_token":"A3","refresh_token":"R3","expires_in":7200}"#,
        )]);
        let (access, refresh, expires) =
            refresh_access(&agent(), &only_di(&base), "R-OLD").unwrap();

        assert_eq!(access, "A3");
        assert_eq!(
            refresh,
            Some("R3".to_string()),
            "新令牌必须带回来，否则下次续不了"
        );
        assert_eq!(expires, 7200);

        let head = handle.join().unwrap().remove(0);
        assert!(head.contains("grant_type=refresh_token"), "{head}");
        assert!(head.contains("refresh_token=R-OLD"), "{head}");
    }
}
