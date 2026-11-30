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
