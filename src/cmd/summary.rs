//! 命令收尾时说的那几句话：写进去几条、还差几条、下一步跑哪条命令。
//!
//! 抽出来的理由只有一个：这些数字和措辞错了没人会发现。用户不会为一句
//! 「写入结果：成功 3 条」报 bug，他只会在心里觉得这工具不太靠谱。
//! 放在这里才能给它们写断言——命令层本身全是 I/O，测不到。
//!
//! 另一个原因：`dispatch` 里每个分支都自己攒 `done += 1`、`if failed > 0`，
//! 700 行里散着二十来个计数器。变异测试一扫，这些边界全是漏网的。

use anyhow::{Result, anyhow};
use chrono::NaiveDate;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// 账本里读到损坏的行时先提醒一句。损坏会被跳过，但用户得知道
/// 「账本不是完整的」——不然他会以为之前导过的记录凭空消失了。
pub(crate) fn ledger_warning(bad: usize) -> Option<String> {
    if bad == 0 {
        None
    } else {
        Some(format!("提示：运动账本里有 {bad} 行损坏已忽略"))
    }
}

/// 手抄清单里没看懂的那几行。最多列 10 条，剩下的只报个数——
/// 一屏字已经够长了，第 11 条之后没人会逐行看。
pub(crate) fn bad_lines_report(bad: &[(String, String)]) -> Option<String> {
    if bad.is_empty() {
        return None;
    }
    let mut out = String::from("这些行没看懂，已跳过（缺日期/距离/时长的会列在这里）：\n");
    for (line, why) in bad.iter().take(10) {
        out.push_str(&format!("  - {why}：{line}\n"));
    }
    if bad.len() > 10 {
        out.push_str(&format!("  …… 还有 {} 行\n", bad.len() - 10));
    }
    out.push('\n');
    Some(out)
}

/// 只给了 `--upload`、既没图也没文本：这次是「把已经认出来的那几场写进去」。
///
/// 预演也算——`--dry-run` 也要先把磁盘上那几场读出来才有的可打印。
///
/// 参数用「空/没有」而不是「有」：调用点就不必写 `!images.is_empty()`，
/// 少一个 `!` 就少一次「删掉这个 `!` 有没有测试会红」的争论。
pub(crate) fn store_only_run(upload: bool, no_images: bool, no_text: bool) -> bool {
    upload && no_images && no_text
}

/// 同上，而且真的要动账号（不是预演）。这时候还没确认登录，得先把清单刷一遍。
pub(crate) fn wants_upload_only(
    upload: bool,
    dry_run: bool,
    no_images: bool,
    no_text: bool,
) -> bool {
    should_login(upload, dry_run) && store_only_run(upload, no_images, no_text)
}

/// 只有账本里有东西时才重写清单。
///
/// 空账本重写一遍会把清单覆盖成一张空表，用户打开会以为自己记录全丢了。
pub(crate) fn should_rewrite_checklist(stored: &[ferry::cert::Certificate]) -> bool {
    !stored.is_empty()
}

/// 真的要动账号了吗？预演（--dry-run）只是识别，不该问人要密码。
pub(crate) fn should_login(upload: bool, dry_run: bool) -> bool {
    upload && !dry_run
}

/// 认不出日期时要不要专门教一句「用 --date 补」。
///
/// 只在用户**没给**日期时教。给了还认不出来，说明问题在别处，
/// 再让人补一遍日期只会更糊涂。
pub(crate) fn need_date_hint(message: &str, has_date: bool) -> bool {
    message.contains("没认出比赛日期") && !has_date
}

/// 这一场要不要跳过：磁盘上已经标了「写进过 Connect」，而用户没加 --force。
///
/// 跳过是为了不再往账号里塞第二条一样的活动；`--force` 是唯一的重传口子。
pub(crate) fn should_skip_uploaded(uploaded: bool, force: bool) -> bool {
    uploaded && !force
}

/// 这个名字是不是没写失败——只有没报错的才记进账本，否则下次不会重传。
pub(crate) fn not_failed(name: &str, failed: &HashSet<String>) -> bool {
    !failed.contains(name)
}

/// 按文件路径判断同上；拿不到文件名（非 UTF-8）就算没写成功，
/// 宁可下次多传一次，也别记成「已传」然后永远不再传。
pub(crate) fn sent_ok(file: &Path, failed: &HashSet<&str>) -> bool {
    file.file_name()
        .and_then(|x| x.to_str())
        .map(|n| !failed.contains(n))
        .unwrap_or(false)
}

/// 「其中 N 个佳明只说收下了」。0 个的时候不提这件事。
pub(crate) fn accepted_note(n: usize) -> Option<String> {
    if n == 0 {
        None
    } else {
        Some(format!(
            "  其中 {n} 个佳明只说「收下了，在后台处理」——接着去列表里核对"
        ))
    }
}

/// 核对完记进账本之后那句。一条都没查到时不能说「已记进账本」。
pub(crate) fn hits_note(n: usize) -> Option<String> {
    if n == 0 {
        None
    } else {
        Some("已记进账本（只记查到的那些），下次不会重复上传。".to_string())
    }
}

/// `n` 天前。生日那种「往前推」的写法单独抽出来，是因为
/// `-` 写成 `+` 会让「近 30 天」变成「未来 30 天」——症状是查到 0 条。
pub(crate) fn days_ago(today: NaiveDate, n: i64) -> NaiveDate {
    today - chrono::Duration::days(n)
}

/// 「最近 days 天」的起点。**含今天**，所以 days = 1 就是今天这一天。
pub(crate) fn since_days_inclusive(today: NaiveDate, days: u32) -> NaiveDate {
    today - chrono::Duration::days(i64::from(days.max(1)) - 1)
}

/// `ferry run check` 到底查哪一段。
///
/// 默认取成绩单里最早一天的前一天、最晚一天的后一天：多留一天是因为证书印的是
/// 当地日期，账号里可能落在前后一天（跨时区、或者半夜完赛）。
pub(crate) fn check_window(
    earliest: NaiveDate,
    latest: NaiveDate,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(NaiveDate, NaiveDate)> {
    let from_d = match from {
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map_err(|_| anyhow!("--from 要写成 2026-09-01"))?,
        None => days_ago(earliest, 1),
    };
    let to_d = match to {
        Some(s) => NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map_err(|_| anyhow!("--to 要写成 2026-10-01"))?,
        None => latest + chrono::Duration::days(1),
    };
    if from_d > to_d {
        return Err(anyhow!("--from 比 --to 还晚"));
    }
    Ok((from_d, to_d))
}

/// 核对结果里「在几场、还差几场」。第二个值决定要不要教人怎么补。
///
/// 用 `saturating_sub`：真出现过同一场比赛被算两遍的情况，
/// 算成负数会 panic，而那时候屏幕上正显示着「核对通过」。
pub(crate) fn check_tally(total: usize, missing: usize) -> (usize, bool) {
    (total.saturating_sub(missing), missing > 0)
}

/// 「没标 ↑ 的那几条」这句。账本是空的时候必须说清：
/// 那不是「不是你导的」，是这台机器根本没记录可查。
pub(crate) fn others_note(total: usize, mine: usize, ledger_empty: bool) -> Option<String> {
    let others = total.saturating_sub(mine);
    if others == 0 {
        return None;
    }
    if ledger_empty {
        Some(format!(
            "本地账本还是空的（这台机器没导过任何记录），所以「没标来源」的 {others} 条\n\
             说明不了什么——可能都是手表自己记的，也可能是换过电脑之前的记录。"
        ))
    } else {
        Some(format!(
            "没标 ↑ 的那 {others} 条，账本里没有记录。多半是手表自己记的、\n\
             或者别的 App 写的；ferry 导过但你清过账本的话，也会落到这里。"
        ))
    }
}

/// 没加 `--yes` 时只给一条能照抄的命令，返回 `Some` 表示「什么都别删」。
///
/// 删活动是不可逆的，所以默认永远是预览：用户得看到要删哪几条、再亲手加上 `--yes`。
pub(crate) fn rm_preview(yes: bool, ids: &[i64]) -> Option<String> {
    if yes {
        return None;
    }
    let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(" ");
    Some(format!(
        "\n现在什么都没删。确认无误就加 --yes 再跑一次：\n  ferry run rm {list} --yes"
    ))
}

/// 还有没删掉的吗。没删掉通常是有备份写不进去之类的硬原因，得让人再试一次。
pub(crate) fn rm_left(ok: usize, total: usize) -> bool {
    ok < total
}

/// 账本按通道数一数。用 `BTreeMap` 是为了输出顺序稳定——
/// 同一个账本跑两次给出两种顺序，用户会以为账本被改过。
pub(crate) fn tally_channels<'a>(
    channels: impl Iterator<Item = &'a str>,
) -> BTreeMap<&'a str, usize> {
    let mut by: BTreeMap<&'a str, usize> = BTreeMap::new();
    for ch in channels {
        *by.entry(ch).or_default() += 1;
    }
    by
}

/// 一场成绩单写进 Connect 的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CertUpload {
    Done,
    Skipped,
    Failed,
}

/// 三个数从同一份结果里数出来，不是各写一个 `+= 1`。
///
/// 分开数的时候，漏掉一个 `+=`、或者把它写成 `*= 1`，屏幕上的数字会变成 0
/// 而程序照样跑完——这是最不该出错的地方，它决定用户要不要再手填一遍。
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct UploadTally {
    pub(crate) done: usize,
    pub(crate) skipped: usize,
    pub(crate) failed: usize,
}

impl UploadTally {
    pub(crate) fn count(results: &[CertUpload]) -> Self {
        let mut t = Self::default();
        for r in results {
            match r {
                CertUpload::Done => t.done += 1,
                CertUpload::Skipped => t.skipped += 1,
                CertUpload::Failed => t.failed += 1,
            }
        }
        t
    }

    /// 清单要不要重写：只有真写进去了才重写。
    /// 一条没写进去还重写一遍，等于把 mtime 改了、内容没变，
    /// 用户看到「清单已更新」会以为打上勾了。
    pub(crate) fn rewrite_checklist(&self) -> bool {
        self.done > 0
    }

    pub(crate) fn line(&self) -> String {
        format!(
            "写入结果：成功 {} 条，已有跳过 {} 条，失败 {} 条。",
            self.done, self.skipped, self.failed
        )
    }

    /// 收尾该说哪一句。有失败就先说失败怎么补——那是唯一需要动手的；
    /// 全都没事才提核对。什么都没发生就什么都不说。
    pub(crate) fn next_step(&self, checklist: &str) -> Option<String> {
        if self.failed > 0 {
            Some(format!("失败的照着清单在网页上填一次就行：{checklist}"))
        } else if self.skipped > 0 || self.done > 0 {
            Some("想核对一下：ferry run check（看这几场到底在不在）".to_string())
        } else {
            None
        }
    }
}

/// 读了一行、但一个字节都没有：EOF。Ctrl-D 和管道结束都是这个。
pub(crate) fn is_eof(read: usize) -> bool {
    read == 0
}

/// 扫到歌了、但一首都不够格时说哪一句。
///
/// 「这里没有歌」和「这里有 N 个文件都太小」是两种处境：后者说明用户
/// 明明放了东西，得让他知道 filter 在哪一条上把他挡了。
pub(crate) fn no_songs_hint(seen_audio: usize) -> String {
    if seen_audio == 1 {
        "这个音频文件小于 500KB——像铃声或片段，我没当成完整的歌。".to_string()
    } else if seen_audio > 1 {
        format!("这里 {seen_audio} 个音频文件都小于 500KB——像铃声或片段，我没当成完整的歌。")
    } else {
        "这里没有歌。".to_string()
    }
}

/// 这一类里有没有东西要送。0 件就别开那一节——开了只能打印一句「没有要传的歌」。
pub(crate) fn pending(count: usize) -> bool {
    count > 0
}

/// 开头那句「看了一眼」。空目录不必先说一句「什么都没有」再补「是空的」。
pub(crate) fn survey_should_print(has_work: bool, other: usize) -> bool {
    has_work || other > 0
}

/// 一件能送的都没有时，到底是「空目录」还是「里面全是看不懂的东西」。
///
/// 这两种用户要做的事完全不同：一个是路径选错了，一个是文件类型不对。
pub(crate) fn nothing_to_send(has_work: bool, other: usize, hint: &str) -> Option<String> {
    if has_work {
        None
    } else if other > 0 {
        Some(format!("这里没有能送进佳明的东西。\n{hint}"))
    } else {
        Some(format!("这个文件夹是空的。\n{hint}"))
    }
}

/// 「跳过明细」那一行。三种跳过原因各自计数，全是 0 就不提。
pub(crate) fn skip_details(
    on_watch: usize,
    on_watch_other: usize,
    sent_before: usize,
) -> Option<String> {
    if on_watch == 0 && on_watch_other == 0 && sent_before == 0 {
        return None;
    }
    Some(format!(
        "  跳过明细: 手表本目录已有 {on_watch} 首，其他目录已有 {on_watch_other} 首，已传过 {sent_before} 首"
    ))
}

/// 跳过清单最多列 5 条，多出来的报个数就够。
pub(crate) fn skipped_overflow(total: usize) -> Option<String> {
    if total > 5 {
        Some(format!("  …… 还有 {} 首被跳过", total - 5))
    } else {
        None
    }
}

/// 因为「已经传过」被跳过时，告诉人怎么重传。加了 --force 就别再念了。
pub(crate) fn sent_before_hint(sent_before: usize, force: bool) -> Option<String> {
    if sent_before > 0 && !force {
        Some("提示: 想重传被记为「已传过」的歌，加 --force".to_string())
    } else {
        None
    }
}

/// 要传的字节数超过剩余空间。正好装得下（相等）不算超——
/// 卡着边的那一次真能传完，多警告一句只会让人白分批。
pub(crate) fn not_enough_space(need: u64, free: u64) -> bool {
    need > free
}

/// 待传清单里「改名」那个箭头。名字没变就什么都不写。
pub(crate) fn rename_arrow(remote: &str, local: &str) -> String {
    if remote != local {
        format!("  ->  {remote}")
    } else {
        String::new()
    }
}

/// 有几首要先转码。0 首就别提这件事。
pub(crate) fn transcode_summary(n: usize) -> Option<String> {
    if n == 0 {
        None
    } else {
        Some(format!(
            "其中 {n} 首是无损/冷门格式，会先转成 192k MP3 再传"
        ))
    }
}

/// 进度那一行。同一个序号只打一次——`upload` 是按块回调的，
/// 不挡一下会把 `[1/9]` 打十几遍。
pub(crate) fn progress_line(cur: usize, all: usize, name: &str, last: usize) -> Option<String> {
    if cur == last {
        None
    } else {
        Some(format!("[{cur}/{all}] {name}"))
    }
}

/// 一个运动记录都没读出来：几乎没有内容、也没有「之前导过」的记录。
pub(crate) fn nothing_read(kept: usize, already: usize) -> bool {
    kept == 0 && already == 0
}

/// 认出来了、还没登录，要不要当场问一句。
///
/// `answer` 是个闭包，只在真有东西没写进去时才会被调用——
/// 都已经在账号里了还问一次，是拿登录烦人。
pub(crate) fn login_offer(pending_empty: bool, answer: impl FnOnce() -> bool) -> bool {
    !pending_empty && answer()
}

/// 要不要当场问「现在写进账号吗」：还没登录、而且是在真终端里。
///
/// 两个条件缺一不可：已经有登录态就别再问；管道里问了也没人能答，
/// `ask_yes` 会立刻读到 EOF，被当成「不」，白打印一行提问。
pub(crate) fn may_offer_login(has_client: bool, is_terminal: bool) -> bool {
    !has_client && is_terminal
}

/// 不是真终端（管道、脚本、CI）时补的那句话：想让它自己写进账号，先登录。
pub(crate) fn login_hint_if_piped(is_terminal: bool) -> Option<String> {
    if is_terminal {
        None
    } else {
        Some("（想让它自己写进账号，先登录一次：ferry run login）".to_string())
    }
}

/// 三件事合起来的账：确认几件、没验上几件、还差哪一步、哪几件没成。
///
/// 三个 `+= 1` 散在三段 `match` 里的时候，漏掉一个屏幕上就少一个数字，
/// 而程序照样跑完——正是这种地方最不该出错。
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ShipTally {
    pub(crate) confirmed: usize,
    pub(crate) unverified: usize,
    pub(crate) waiting_watch: bool,
    pub(crate) waiting_login: bool,
    pub(crate) trouble: Vec<&'static str>,
}

impl ShipTally {
    /// 记一件做成的。
    pub(crate) fn done(&mut self, confirmed: usize, unverified: usize) {
        self.confirmed += confirmed;
        self.unverified += unverified;
    }

    /// 记一件「还差一步」。`needs_login` 说明这一类缺的是登录而不是插表。
    pub(crate) fn waiting(&mut self, needs_login: bool) {
        if needs_login {
            self.waiting_login = true;
        } else {
            self.waiting_watch = true;
        }
    }

    /// 记一件没成。只记名字，原因已经当场打印过一遍了。
    pub(crate) fn failed(&mut self, label: &'static str) {
        self.trouble.push(label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn 账本没坏行就不打扰() {
        assert_eq!(ledger_warning(0), None);
        assert_eq!(
            ledger_warning(2).unwrap(),
            "提示：运动账本里有 2 行损坏已忽略"
        );
    }

    #[test]
    fn 没看懂的行最多列十条再报个余数() {
        assert_eq!(bad_lines_report(&[]), None);

        let few = vec![("a b".to_string(), "缺距离".to_string())];
        let text = bad_lines_report(&few).unwrap();
        assert!(text.contains("缺距离：a b"), "{text}");
        assert!(!text.contains("还有"), "一条而已，不用报余数：{text}");

        // 正好 10 条：全列出来，别多报一行「还有 0 行」
        let ten: Vec<_> = (0..10)
            .map(|i| (format!("第{i}行"), "没看懂".to_string()))
            .collect();
        let text = bad_lines_report(&ten).unwrap();
        assert_eq!(text.matches("  - 没看懂：").count(), 10, "{text}");
        assert!(!text.contains("还有"), "正好十条不该有省略提示：{text}");

        // 12 条：列 10 条 + 「还有 2 行」
        let twelve: Vec<_> = (0..12)
            .map(|i| (format!("第{i}行"), "没看懂".to_string()))
            .collect();
        let text = bad_lines_report(&twelve).unwrap();
        assert_eq!(text.matches("  - 没看懂：").count(), 10, "{text}");
        assert!(text.contains("还有 2 行"), "{text}");
        assert!(!text.contains("第11行"), "第 11 条起不列：{text}");
    }

    #[test]
    fn 只上传不识别要四个条件都成立() {
        // 一张真值表：把 `&&` 写成 `||`、或者漏掉 `!dry_run`，都会有一行对不上
        for upload in [false, true] {
            for dry_run in [false, true] {
                for no_images in [false, true] {
                    for no_text in [false, true] {
                        let want = upload && !dry_run && no_images && no_text;
                        assert_eq!(
                            wants_upload_only(upload, dry_run, no_images, no_text),
                            want,
                            "upload={upload} dry_run={dry_run} no_images={no_images} no_text={no_text}"
                        );
                    }
                }
            }
        }
        // 「只上传」的两种口径：预演也算只上传，但不是真的要动账号
        for upload in [false, true] {
            for no_images in [false, true] {
                for no_text in [false, true] {
                    let want = upload && no_images && no_text;
                    assert_eq!(store_only_run(upload, no_images, no_text), want);
                    // 要动账号的那种一定也是「只上传」的子集
                    if wants_upload_only(upload, false, no_images, no_text) {
                        assert!(store_only_run(upload, no_images, no_text));
                    }
                }
            }
        }
        assert!(store_only_run(true, true, true));
        assert!(!wants_upload_only(true, true, true, true), "预演不动账号");

        assert!(should_login(true, false));
        assert!(!should_login(true, true), "预演不该问人要密码");
        assert!(!should_login(false, false));
    }

    #[test]
    fn 空账本不重写清单() {
        assert!(!should_rewrite_checklist(&[]), "空表会把已有清单覆盖掉");
        let one = vec![ferry::cert::Certificate {
            race: "兰州马拉松".into(),
            date: NaiveDate::parse_from_str("2026-09-20", "%Y-%m-%d").unwrap(),
            start_time: None,
            distance_m: 42195.0,
            duration_secs: 13930,
            bib: None,
            name: None,
            source: "a.png".into(),
            uploaded_at: None,
            activity_id: None,
        }];
        assert!(should_rewrite_checklist(&one));
    }

    #[test]
    fn 只有在没给日期时才教补日期() {
        let msg = "没认出比赛日期";
        assert!(need_date_hint(msg, false));
        assert!(!need_date_hint(msg, true), "给了日期就别再教一遍");
        // 别的错误不该被这句拦住
        assert!(!need_date_hint("没认出成绩", false));
        assert!(!need_date_hint("", false));
    }

    #[test]
    fn 已写入过的跳过除非强制() {
        assert!(should_skip_uploaded(true, false));
        assert!(
            !should_skip_uploaded(true, true),
            "--force 是唯一的重传口子"
        );
        assert!(!should_skip_uploaded(false, false));
        assert!(!should_skip_uploaded(false, true));
    }

    #[test]
    fn 失败清单里的名字不记账() {
        let failed: HashSet<String> = ["a.fit".to_string(), "b.fit".to_string()].into();
        assert!(!not_failed("a.fit", &failed));
        assert!(not_failed("c.fit", &failed));
        assert!(
            not_failed("A.FIT", &failed),
            "名字区分大小写，和上传时的写法一致"
        );
        assert!(not_failed("", &failed), "空名字不在清单里就算没失败");

        let failed_refs: HashSet<&str> = ["a.fit"].into();
        assert!(!sent_ok(Path::new("/tmp/a.fit"), &failed_refs));
        assert!(sent_ok(Path::new("/tmp/c.fit"), &failed_refs));
        // 拿不到文件名（比如非 UTF-8）：不记账，宁可下次再传一次
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let odd = std::path::PathBuf::from(std::ffi::OsStr::from_bytes(b"/tmp/\xff.fit"));
            assert!(!sent_ok(&odd, &failed_refs));
        }
    }

    #[test]
    fn 零个的时候不提那两件事() {
        assert_eq!(accepted_note(0), None);
        assert!(accepted_note(2).unwrap().contains("2 个"));
        assert_eq!(hits_note(0), None);
        assert!(hits_note(1).unwrap().contains("已记进账本"));
    }

    #[test]
    fn 往前推天数别推成未来() {
        let today = d("2026-12-01");
        assert_eq!(days_ago(today, 30), d("2026-11-01"));
        assert_eq!(days_ago(today, 1), d("2026-11-30"));
        assert_eq!(days_ago(today, 0), today);
        // 跨月、跨年都要对
        assert_eq!(days_ago(d("2026-01-01"), 1), d("2025-12-31"));

        // 「最近 N 天」含今天：1 天就是今天这一天，7 天是从 6 天前算起
        assert_eq!(since_days_inclusive(today, 1), today);
        assert_eq!(since_days_inclusive(today, 7), d("2026-11-25"));
        assert_eq!(since_days_inclusive(today, 30), d("2026-11-02"));
        assert_eq!(since_days_inclusive(today, 0), today, "0 天当 1 天");
    }

    #[test]
    fn 核对的默认窗口前后各多留一天() {
        let (from, to) = check_window(d("2026-10-18"), d("2026-11-08"), None, None).unwrap();
        assert_eq!(from, d("2026-10-17"), "最早一场的前一天");
        assert_eq!(to, d("2026-11-09"), "最晚一场的后一天");

        let (from, to) = check_window(
            d("2026-10-18"),
            d("2026-11-08"),
            Some("2026-10-01"),
            Some("2026-10-31"),
        )
        .unwrap();
        assert_eq!((from, to), (d("2026-10-01"), d("2026-10-31")));

        // 同一天可以查（`>` 写成 `>=` 会把它当成倒序）
        let (from, to) = check_window(
            d("2026-10-18"),
            d("2026-10-18"),
            Some("2026-10-01"),
            Some("2026-10-01"),
        )
        .unwrap();
        assert_eq!(from, to);

        let err = check_window(
            d("2026-10-18"),
            d("2026-11-08"),
            Some("2026-11-01"),
            Some("2026-10-01"),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("--from 比 --to 还晚"), "{err}");

        for bad in ["2026/10/01", "10-01", ""] {
            let err = check_window(d("2026-10-18"), d("2026-11-08"), Some(bad), None)
                .unwrap_err()
                .to_string();
            assert!(err.contains("--from 要写成 2026-09-01"), "{bad:?} → {err}");
        }
        let err = check_window(d("2026-10-18"), d("2026-11-08"), None, Some("20261001"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("--to 要写成 2026-10-01"), "{err}");
    }

    #[test]
    fn 核对结果里在的几场和还差的几场() {
        assert_eq!(check_tally(3, 1), (2, true));
        assert_eq!(check_tally(3, 0), (3, false));
        assert_eq!(check_tally(0, 0), (0, false));
        // 异常输入不许 panic
        assert_eq!(check_tally(1, 2), (0, true));
    }

    #[test]
    fn 没标来源的那几条按账本空不空说两种话() {
        assert_eq!(others_note(5, 5, false), None, "全都标了就不用解释");
        assert_eq!(others_note(0, 0, true), None);

        let empty = others_note(5, 3, true).unwrap();
        assert!(empty.contains("2 条"), "{empty}");
        assert!(empty.contains("账本还是空的"), "{empty}");
        assert!(empty.contains("说明不了什么"), "{empty}");

        let has = others_note(5, 3, false).unwrap();
        assert!(has.contains("2 条"), "{has}");
        assert!(!has.contains("账本还是空的"), "{has}");
        assert!(has.contains("手表自己记的"), "{has}");
    }

    #[test]
    fn 删除默认只给命令不动手() {
        assert!(rm_preview(true, &[1, 2]).is_none(), "加了 --yes 才是真删");

        let preview = rm_preview(false, &[667520585, 667520586]).unwrap();
        assert_eq!(
            preview,
            "\n现在什么都没删。确认无误就加 --yes 再跑一次：\n  \
             ferry run rm 667520585 667520586 --yes"
        );

        // 还有没删掉的才叫人再跑一次
        assert!(rm_left(1, 2));
        assert!(!rm_left(2, 2), "全删完不该再催");
        assert!(!rm_left(2, 1));
    }

    #[test]
    fn 账本按通道数且顺序稳定() {
        let empty = tally_channels(std::iter::empty());
        assert!(empty.is_empty());

        let t = tally_channels(["watch", "connect", "watch", "ready"].into_iter());
        assert_eq!(t.len(), 3);
        assert_eq!(t["watch"], 2);
        assert_eq!(t["connect"], 1);
        assert_eq!(t["ready"], 1);
        // BTreeMap 的顺序是按键排的，和插入顺序无关
        assert_eq!(
            t.keys().copied().collect::<Vec<_>>(),
            ["connect", "ready", "watch"]
        );
    }

    #[test]
    fn 写入结果三个数从同一份清单数出来() {
        use CertUpload::*;
        let t = UploadTally::count(&[Done, Failed, Done, Skipped]);
        assert_eq!((t.done, t.failed, t.skipped), (2, 1, 1));
        assert_eq!(t.line(), "写入结果：成功 2 条，已有跳过 1 条，失败 1 条。");

        let none = UploadTally::count(&[]);
        assert_eq!(none, UploadTally::default());
        assert_eq!(
            none.line(),
            "写入结果：成功 0 条，已有跳过 0 条，失败 0 条。"
        );
    }

    #[test]
    fn 只有真写进去才重写清单() {
        use CertUpload::*;
        assert!(!UploadTally::count(&[Failed, Skipped]).rewrite_checklist());
        assert!(UploadTally::count(&[Skipped, Done]).rewrite_checklist());
        assert!(!UploadTally::count(&[]).rewrite_checklist());
    }

    #[test]
    fn 收尾先说失败再说核对() {
        use CertUpload::*;
        let with_fail = UploadTally::count(&[Done, Failed]);
        let text = with_fail.next_step("/tmp/清单.md").unwrap();
        assert!(text.contains("网页上填一次"), "{text}");
        assert!(text.contains("/tmp/清单.md"), "得说清是哪张清单：{text}");
        assert!(
            !text.contains("ferry run check"),
            "有失败时先别让人去核对：{text}"
        );

        let only_done = UploadTally::count(&[Done]);
        assert!(
            only_done
                .next_step("/tmp")
                .unwrap()
                .contains("ferry run check")
        );
        let only_skip = UploadTally::count(&[Skipped]);
        assert!(
            only_skip
                .next_step("/tmp")
                .unwrap()
                .contains("ferry run check")
        );

        assert_eq!(
            UploadTally::count(&[]).next_step("/tmp"),
            None,
            "什么都没发生就别说话"
        );
    }
}

/// 送东西这一路的判断：跳过明细、进度行、三件事合起来的账。
/// 它们各自的输出都在屏幕上，错了很难被发现——这层就是给它们写断言的地方。
#[cfg(test)]
mod ship_tests {
    use super::*;

    #[test]
    fn 读回零字节就是结束() {
        assert!(is_eof(0));
        assert!(!is_eof(1));
        assert!(!is_eof(42));
    }

    #[test]
    fn 没有歌的三种说法() {
        assert_eq!(no_songs_hint(0), "这里没有歌。");
        assert!(no_songs_hint(1).contains("这个音频文件"));
        assert!(no_songs_hint(1).contains("500KB"));
        // 多个的时候要报出个数，用户才知道被挡的是哪一批
        let many = no_songs_hint(7);
        assert!(many.contains("7 个音频文件"), "{many}");
        assert!(many.contains("500KB"), "{many}");
    }

    #[test]
    fn 一件都没有就不开那一节() {
        assert!(!pending(0));
        assert!(pending(1));
        assert!(pending(99));
    }

    #[test]
    fn 空目录不先说我看了什么() {
        assert!(!survey_should_print(false, 0), "空目录没什么可看");
        assert!(survey_should_print(false, 3), "有看不懂的东西也要说");
        assert!(survey_should_print(true, 0));
    }

    #[test]
    fn 没东西可送时说清是空目录还是类型不对() {
        assert_eq!(nothing_to_send(true, 0, "提示"), None);
        assert_eq!(nothing_to_send(true, 5, "提示"), None, "有活干就别报错");

        let empty = nothing_to_send(false, 0, "我认三种：歌…").unwrap();
        assert!(empty.starts_with("这个文件夹是空的。"), "{empty}");
        assert!(empty.contains("我认三种"), "{empty}");

        let other = nothing_to_send(false, 2, "我认三种：歌…").unwrap();
        assert!(other.starts_with("这里没有能送进佳明的东西。"), "{other}");
        assert!(!other.contains("空的"), "{other}");
    }

    #[test]
    fn 跳过明细三种计数各归各位() {
        assert_eq!(skip_details(0, 0, 0), None);

        let only_watch = skip_details(3, 0, 0).unwrap();
        assert!(only_watch.contains("本目录已有 3 首"), "{only_watch}");
        assert!(only_watch.contains("其他目录已有 0 首"), "{only_watch}");

        // 三个数都不一样：顺序写错了立刻能看出来
        let all = skip_details(3, 4, 5).unwrap();
        assert!(all.contains("本目录已有 3 首"), "{all}");
        assert!(all.contains("其他目录已有 4 首"), "{all}");
        assert!(all.contains("已传过 5 首"), "{all}");

        // 只要有一个不是 0 就要打印，不能只在「本目录」有才打印
        assert!(skip_details(0, 0, 1).is_some());
        assert!(skip_details(0, 1, 0).is_some());
    }

    #[test]
    fn 跳过清单超过五条才报余数() {
        assert_eq!(skipped_overflow(0), None);
        assert_eq!(skipped_overflow(5), None, "正好五条，全列出来了");
        assert_eq!(skipped_overflow(9).unwrap(), "  …… 还有 4 首被跳过");
    }

    #[test]
    fn 已传过的提示只在没加force时出现() {
        assert_eq!(sent_before_hint(0, false), None, "没有就不提");
        assert!(sent_before_hint(1, false).unwrap().contains("--force"));
        assert_eq!(sent_before_hint(1, true), None, "已经加了就别再念");
    }

    #[test]
    fn 正好装得下不算超() {
        assert!(!not_enough_space(100, 100), "卡着边的那次真能传完");
        assert!(not_enough_space(101, 100));
        assert!(!not_enough_space(0, 0));
        assert!(!not_enough_space(1, 100));
    }

    #[test]
    fn 名字没变就不画箭头() {
        assert_eq!(rename_arrow("晴天", "晴天"), "");
        assert_eq!(rename_arrow("晴天_1", "晴天"), "  ->  晴天_1");
        assert_eq!(rename_arrow("a", "b"), "  ->  a");
    }

    #[test]
    fn 转码的首数别写反() {
        assert_eq!(transcode_summary(0), None);
        let one = transcode_summary(1).unwrap();
        assert!(one.contains("其中 1 首"), "{one}");
        assert!(one.contains("192k MP3"), "{one}");
    }

    #[test]
    fn 同一个序号只报一次进度() {
        assert_eq!(
            progress_line(1, 9, "晴天", 0),
            Some("[1/9] 晴天".to_string())
        );
        assert_eq!(progress_line(1, 9, "晴天", 1), None, "同一首别重复打");
        // 最后一件也要打出来，别因为「和上一件同名」被吞掉
        assert_eq!(
            progress_line(9, 9, "晴天", 8),
            Some("[9/9] 晴天".to_string())
        );
    }

    #[test]
    fn 一条记录都没读出来才算白读() {
        assert!(nothing_read(0, 0));
        assert!(!nothing_read(1, 0), "读到了就不算白读");
        assert!(!nothing_read(0, 1), "之前导过也是有用的结果");
    }

    #[test]
    fn 没东西要写进去时别问要不要登录() {
        assert!(!login_offer(true, || panic!("不该问")));
        assert!(login_offer(false, || true));
        assert!(!login_offer(false, || false));
    }

    #[test]
    fn 已经登录了或者不在终端里都别问() {
        assert!(may_offer_login(false, true));
        assert!(!may_offer_login(true, true), "已经在账号里了，别拿登录烦人");
        assert!(!may_offer_login(false, false), "管道里问了也没人答");
        assert!(!may_offer_login(true, false));
    }

    #[test]
    fn 管道里跑才补登录提示() {
        assert_eq!(login_hint_if_piped(true), None, "真终端里已经问过了");
        assert!(
            login_hint_if_piped(false)
                .unwrap()
                .contains("ferry run login")
        );
    }

    #[test]
    fn 三件事的账要累加() {
        let mut t = ShipTally::default();
        t.done(2, 1);
        t.done(3, 0);
        assert_eq!((t.confirmed, t.unverified), (5, 1));

        t.waiting(false);
        assert!(t.waiting_watch);
        assert!(!t.waiting_login);

        t.waiting(true);
        assert!(t.waiting_login);

        t.failed("歌");
        t.failed("成绩单");
        assert_eq!(t.trouble, vec!["歌", "成绩单"]);
    }
}
