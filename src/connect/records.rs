//! 活动记录：读详情、删记录、上传后回列表核对。
//!
//! 「删」不可逆，这一层只做两件事：先读回来让人看清是什么，再按点名的编号动手。
//! 判重靠内容指纹（开始时刻 + 距离 + 时长），不靠名字，也不靠 isManualActivity。

use super::ConfirmResult;
use super::auth::{describe, truncate, with_di_headers};
use anyhow::{Context, Result};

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

pub(crate) fn card_from_json(v: &serde_json::Value) -> ActivityCard {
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

pub(crate) fn fetch_activity(
    agent: &ureq::Agent,
    base: &str,
    token: &str,
    id: i64,
) -> Result<ActivityCard> {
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

pub(crate) fn erase_activity(agent: &ureq::Agent, base: &str, token: &str, id: i64) -> Result<()> {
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
pub(crate) fn confirm_uploaded(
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
    for _ in 0..tries.max(1) {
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
        // 还有没查到的，等一会儿再问一遍（佳明收下文件后要处理一阵才入库）。
        // 只有「还有下一轮」才等——第一次请求前没什么可等的。
        std::thread::sleep(pause);
    }
    out.missing = pending;
    Ok(out)
}

/// 列表里那条是不是「本地这一场」。
///
/// 开始时刻（本地时区，容差 2 分钟）+ 距离（容差 2%，至少 50 米）+ 时长（容差 2 分钟）
/// 三样一起认。只比距离会认错——同一个账号里同一天跑两趟 5 公里有的是。
pub(crate) fn same_run(db: &crate::personal::Activity, act: &crate::activity::Activity) -> bool {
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

/// 账本里那一笔，是不是账号里这条活动。
///
/// 两边记的形态不同：账本存 UTC 秒，佳明给的是本地时间字符串
/// （`2026-11-29 07:10:00`）。这里把本地时间折回时间戳，再交给
/// `activity::model::same_run` 那一份指纹比（开始时刻 ±3 分钟、时长 ±1 分钟、
/// 距离 2%）——判据只有一份，不给「看账号」另立一套算法。
pub fn ledger_matches(rec: &crate::activity::RunRecord, a: &crate::personal::Activity) -> bool {
    let Some(ts) = local_stamp(&a.start_local) else {
        return false;
    };
    crate::activity::model::same_run(
        rec.start,
        rec.duration,
        f64::from(rec.distance),
        ts,
        a.duration_secs.round().max(0.0) as u32,
        a.distance_m,
    )
}

/// `2026-11-29 07:10:00` / `2026-11-29T07:10:00.0` → UTC 时间戳。
/// 认不出就返回 `None`：宁可说「账本里没有」，也不要瞎猜一条出来。
fn local_stamp(start_local: &str) -> Option<i64> {
    let head: String = start_local.chars().take(19).collect();
    let head = head.replace('T', " ");
    let naive = chrono::NaiveDateTime::parse_from_str(&head, "%Y-%m-%d %H:%M:%S").ok()?;
    Some(
        naive
            .and_local_timezone(chrono::Local)
            .single()?
            .timestamp(),
    )
}

pub(crate) fn clock_secs(hhmm: &str) -> Option<i64> {
    let (h, m) = hhmm.split_once(':')?;
    Some(h.trim().parse::<i64>().ok()? * 3600 + m.trim().parse::<i64>().ok()? * 60)
}
