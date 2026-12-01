//! 把识别结果变成人能用的一屏字：待填清单和可打印的对账单。

use super::Certificate;
use crate::activity::manual::{self, ManualRun};
use crate::activity::model::km_number;

/// 还没进 Connect 的那几场，按手机 App 的填写顺序排好，直接打在屏幕上。
///
/// 清单是个文件，用户未必会打开；这句话跑完就在眼前，照着填完就完事。
/// 全部写进去了就返回空串，调用方不打印。
pub fn render_fill_guide(certs: &[Certificate]) -> String {
    let pending: Vec<&Certificate> = certs.iter().filter(|c| !c.is_uploaded()).collect();
    if pending.is_empty() {
        return String::new();
    }

    let mut out = String::new();
    out.push_str("\n还没进佳明账号。这一步只能在电脑网页上做——手机 App 里没有入口：\n\n");
    out.push_str(&format!("  {}\n\n", manual::WEB_FILL_STEPS));
    out.push_str("  类型选「跑步」，下面每组数字对应一次「保存」：\n\n");
    for (i, c) in pending.iter().enumerate() {
        // 没印起跑时刻就按项目的统一默认值，别在这儿另写一个字面量
        let (start, guessed) = match c.start_time {
            Some(t) => (t.format("%H:%M").to_string(), false),
            None => (
                crate::util::default_start_time()
                    .format("%H:%M")
                    .to_string(),
                true,
            ),
        };
        out.push_str(&format!("  【{}】{}\n", i + 1, c.race));
        // 「（按默认）」四个字很重要：不然用户会以为这是从成绩单上认出来的
        let mark = if guessed {
            "（没印，按默认）"
        } else {
            ""
        };
        out.push_str(&format!(
            "       日期 {} ｜ 开始 {}{} ｜ 距离 {} km ｜ 时长 {}\n",
            c.date.format("%Y-%m-%d"),
            start,
            mark,
            km_number(c.km()),
            manual::format_duration(c.duration_secs)
        ));
    }
    // 到这儿就够了。别在最后再塞「可选高级功能」——那是给不耐烦的人添负担。
    out.push_str("\n填完就完事了。\n");
    out
}

/// 清单末尾那句「其中几场已写入」。
///
/// 一场都没写进去就不加这句（说了等于没说）；全写完了就不能再叫人「剩下照着填」——
/// 那时候已经没有剩下的了，照着填反而会让人以为漏了什么。
pub(crate) fn uploaded_summary(done: usize, total: usize) -> Option<String> {
    if done == 0 {
        None
    } else if done >= total {
        Some(format!("\n> 这 {total} 场都已经写进 Connect 了。\n"))
    } else {
        Some(format!(
            "\n> 其中 {done} 场已经写进 Connect，剩下的照着上面填一次就行。\n"
        ))
    }
}

/// 把所有成绩单渲染成一张可打印的清单。
pub fn render_checklist(certs: &[Certificate]) -> String {
    let runs: Vec<ManualRun> = certs.iter().map(|c| c.to_manual_run()).collect();
    let marks: Vec<String> = certs
        .iter()
        .map(|c| match (&c.uploaded_at, &c.activity_id) {
            (Some(_), Some(id)) => format!("已写入 #{id}"),
            (Some(_), None) => "已写入".to_string(),
            (None, _) => String::new(),
        })
        .collect();
    let mut text = manual::render_with_title_marks(&runs, "比赛成绩 · 手动录入清单", &marks);

    let done = certs.iter().filter(|c| c.is_uploaded()).count();
    if let Some(summary) = uploaded_summary(done, certs.len()) {
        text.push_str(&summary);
    }

    // 补上参赛号这类手填时用不到、但对账有用的信息
    text.push_str("\n## 原始识别结果（对账用）\n\n");
    for c in certs {
        let bib = c.bib.as_deref().unwrap_or("-");
        let state = match (&c.uploaded_at, &c.activity_id) {
            (Some(at), Some(id)) => format!("｜已写入 #{id}（{at}）"),
            (Some(at), None) => format!("｜已写入（{at}）"),
            (None, _) => String::new(),
        };
        text.push_str(&format!(
            "- {} {}｜参赛号 {}{}｜来源 {}\n",
            c.date.format("%Y-%m-%d"),
            c.race,
            bib,
            state,
            c.source
        ));
    }
    text
}
