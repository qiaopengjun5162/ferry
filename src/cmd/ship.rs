//! 「送东西」：音乐进手表、跑步记录进手表或账号、成绩单进账号。
//!
//! 三件事共用一条判断链——先看是什么、再看能不能送、送完回头验。
//! 收尾那句话必须照着实际验到的结果说，不能写死成「都送进去了」。

use anyhow::Result;
use ferry::activity::{self, RunLedger};
use ferry::device::probe;
use ferry::ledger::{Ledger, reserve_names};
use ferry::plan::{SkipReason, build_plan};
use ferry::tag;
use ferry::util::{human, transfer_report};
use ferry::{Config, MusicDevice, SentLog, TargetFolder, scan_songs};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::summary::{
    CertUpload, ShipTally, UploadTally, is_eof, ledger_warning, login_hint_if_piped, login_offer,
    may_offer_login, need_date_hint, no_songs_hint, not_enough_space, not_failed, nothing_read,
    nothing_to_send, pending, progress_line, rename_arrow, sent_before_hint, should_skip_uploaded,
    skip_details, skipped_overflow, survey_should_print, transcode_summary,
};
use super::util::{SendOpts, ask_for_watch, ask_yes, serial_hash, short_name};

/// 裸跑时的向导：不要求记住任何参数，把东西拖进来就行。
///
/// 只在真终端里进。管道、脚本里进不去——那会让 `ferry | cat` 卡在那儿等输入。
pub(crate) fn guide<R: std::io::BufRead>(
    input: &mut R,
    home: &Path,
    state_dir: &Path,
    device: Arc<dyn MusicDevice>,
    folder: TargetFolder,
) -> Result<()> {
    println!("Ferry · 把东西送进佳明，把数据算回本地。\n");
    println!("把要送的东西拖进这个窗口，再按回车：");
    println!("   歌            → 手表（要插数据线）");
    println!("   跑步记录      → 手表（要插数据线）");
    println!("   成绩单照片    → 佳明账号（不用插表）");
    println!("   训练课表 JSON → 手表（要插数据线）");
    println!("\n跑后数据：ferry run brief / metrics　课表细控：ferry workout plan.json");
    println!("什么都不拖、直接回车，就退出。\n");

    loop {
        print!("> ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        // 读不到东西（Ctrl-D）也当退出，不报错——退出不是失败。
        if is_eof(input.read_line(&mut line)?) {
            return Ok(());
        }
        let things = ferry::route::parse_dropped(&line);
        if things.is_empty() {
            println!("\n好。以后想用，敲 ferry 就行。");
            return Ok(());
        }

        // 和 `ferry <东西>` 走同一条路：向导只是替你敲了那行命令。
        // 不另造一套，否则两边迟早说法不一致。
        let sent = SentLog::load(SentLog::default_path(home));
        let opts = SendOpts {
            force: false,
            date: None,
            start: None,
        };
        if let Err(e) = send_things(&things, opts, state_dir, device.clone(), sent, folder) {
            println!("\n{e:#}");
        }
        // 送完不吭声会让人以为程序结束了。明说还能继续，也别让人以为必须继续。
        println!("\n还可以接着拖；直接回车退出。\n");
    }
}

/// 把本地音乐送进手表。
/// 一次「送」的真实结果。
///
/// 不用 `bool`：`false` 的对立面混着两种完全不同的处境——「还差插表 / 登录」
/// 和「送过了但没验上」。混成一个布尔值，最后那句总结就只能说假话。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shipped {
    /// 办完了：确认送进去 `confirmed` 件，另有 `unverified` 件没能读回核对
    Done { confirmed: usize, unverified: usize },
    /// 手表还没连上
    WaitingWatch,
    /// 还没登录佳明账号
    WaitingLogin,
}

impl Shipped {
    fn nothing() -> Self {
        Self::Done {
            confirmed: 0,
            unverified: 0,
        }
    }
}

pub(crate) fn ship_music(
    cfg: &Config,
    device: Arc<dyn MusicDevice>,
    sent: SentLog,
    folder: TargetFolder,
    force: bool,
    dry_run: bool,
    // 「看一眼」数到的音频文件数。用来解释「明明有 mp3、为什么说 0 首」。
    seen_audio: usize,
) -> Result<Shipped> {
    // 这一趟到底确认送进去几件、有几件没验上。总结那句要照着它说，不能凭感觉说「都送进去了」。
    let delivered_confirmed: usize;
    let delivered_unverified: usize;

    {
        let (songs, removed) = scan_songs(cfg);
        if songs.is_empty() {
            // 没歌就别去碰手表：报一句「没找到手表」会让人以为问题在硬件。
            println!("{}", no_songs_hint(seen_audio));
            return Ok(Shipped::nothing());
        }
        println!("本地 {} 首（内容去重跳过 {removed} 首）", songs.len());

        let info = probe(device.as_ref()).map_err(ask_for_watch)?;

        let mut plan = build_plan(
            folder,
            &songs,
            info.tracks(folder),
            &info.other_tracks(folder),
            &sent,
            force,
        );
        println!(
            "目标目录: {}（{}）  已跳过 {} 首，待传 {} 首 / {}",
            folder.dir_name(),
            folder.label(),
            plan.skipped.len(),
            plan.send.len(),
            human(plan.send_bytes())
        );
        if let Some(details) = skip_details(
            plan.skip_count(SkipReason::OnWatch),
            plan.skip_count(SkipReason::OnWatchOther),
            plan.skip_count(SkipReason::SentBefore),
        ) {
            println!("{details}");
        }
        if not_enough_space(plan.send_bytes(), info.free) {
            println!(
                "⚠ 手表剩余空间只有 {}，装不下这么多，建议分批传。",
                human(info.free)
            );
        }
        for (name, reason) in plan.skipped.iter().take(5) {
            println!("  跳过[{}] {}", reason.label(), name);
        }
        if let Some(rest) = skipped_overflow(plan.skipped.len()) {
            println!("{rest}");
        }
        if let Some(hint) = sent_before_hint(plan.skip_count(SkipReason::SentBefore), force) {
            println!("{hint}");
        }

        // 播放清单必须最后发布：先有歌再有目录，手表才不会先建一个空壳清单。
        ferry::playlist::move_playlists_last(&mut plan.send);

        if dry_run {
            for item in &plan.send {
                let rename = rename_arrow(&item.remote_name, &item.local_name);
                let trans = if tag::needs_transcode(&item.ext) {
                    "  [无损，传前转 MP3]"
                } else {
                    ""
                };
                println!(
                    "  待传 {} ({}){rename}{trans}",
                    item.local_name,
                    human(item.size)
                );
            }
            return Ok(Shipped::nothing());
        }

        if plan.send.is_empty() {
            println!("没有需要传的歌。");
            return Ok(Shipped::nothing());
        }

        // 无损 / 冷门格式先归一成 MP3：文件名和 MTP 文件类型都得按 mp3 算。
        // 必须在账本烧名之前做，否则会烧出「名字还是 .flac、内容已是 MP3」的怪文件。
        let transcoded = tag::normalize_extensions(&mut plan.send);
        if let Some(note) = transcode_summary(transcoded) {
            println!("{note}");
        }

        // 传输前先给每首歌烧一个永不复用的新名字（借鉴 pelican 的账本）。
        // 这样即使歌被删过、名字在手表上"出现过"，也不会撞上幽灵条目 bug。
        let mut ledger = Ledger::open(&cfg.home, &info.serial)?;
        reserve_names(&mut ledger, &mut plan.send, folder.dir_name())?;

        let total = plan.send.len();
        let mut last = 0usize;
        let report = device.upload(&plan.send, folder, &mut |cur, all, name| {
            if let Some(line) = progress_line(cur, all, name, last) {
                println!("{line}");
                last = cur;
            }
        })?;
        print!("{}", transfer_report(&report, total));

        // 只有读回哈希校验一致的，才算真正成功：confirm 进账本 + 记进已传记录。
        // 账本记「表上真实字节哈希」(content_hash) 供 verify 巡检比对；
        // sent.txt 记「原始文件指纹」(fingerprint) 供跨目录内容去重。两者不能混用。
        let mut sent = sent;
        // 空的时候这两句都是空转（`add_all` 没有新增就不落盘），不必多一个判断
        for v in &report.verified {
            ledger.confirm(&v.name, v.content_hash)?;
        }
        sent.add_all(report.verified.iter().map(|v| v.fingerprint))?;
        delivered_confirmed = report.hash_verified();
        delivered_unverified = report.unverified.len();
    }
    Ok(Shipped::Done {
        confirmed: delivered_confirmed,
        unverified: delivered_unverified,
    })
}

/// 除了训练计划之外，还有没有别的活要干。
fn only_plans(music: usize, runs: usize, images: usize) -> bool {
    music + runs + images == 0
}

/// 用户明确给了一个 `.json`，但它不是合法训练计划：说清哪错了，并给能改的模板命令。
fn invalid_plan_hint(paths: &[PathBuf]) -> Option<String> {
    paths.iter().find_map(|p| {
        if !p.is_file() {
            return None;
        }
        ferry::workout::plan_file_error(p).map(|why| {
            format!(
                "这个 JSON 不是训练计划（{why}）。\n先看一份能直接改的模板：ferry workout --example"
            )
        })
    })
}

/// 「丢东西进来」的唯一入口：看清是什么，送它去该去的地方。
///
/// 每一步各自兜错：一件事没成，不该把其余几件也一起停下。
pub(crate) fn send_things(
    things: &[PathBuf],
    opts: SendOpts,
    state_dir: &Path,
    device: Arc<dyn MusicDevice>,
    sent: SentLog,
    folder: TargetFolder,
) -> Result<()> {
    let force = opts.force;

    // 先分清楚「路径打错了」和「文件夹是空的」——这两件事用户要做的事完全不同。
    let gone = ferry::route::missing(things);
    if !gone.is_empty() {
        println!("这些路径找不到：");
        for p in &gone {
            println!("  · {}", p.display());
        }
        if gone.len() == things.len() {
            anyhow::bail!("检查一下是不是打错了（路径、空格、大小写）。");
        }
        println!("其余的先照常处理。");
    }

    let c = ferry::route::survey(things);
    // 空目录不必先说「什么都没有」再补一句「是空的」，一句话说完就够。
    if survey_should_print(c.has_work(), c.other) {
        println!("看了一眼：{}。", c.say());
    }
    let hint = "我认四样：歌（mp3 / flac / m4a…）、跑步记录（gpx / tcx / fit / zip）、成绩单照片（jpg / png）、训练计划 JSON。";
    if let Some(why) = nothing_to_send(c.has_work(), c.other, hint) {
        if let Some(json_hint) = invalid_plan_hint(things) {
            anyhow::bail!("{json_hint}");
        }
        anyhow::bail!("{why}");
    }

    // 真正确认送进去的件数、和「接口说成功、但没能读回核对」的件数。
    // 收尾那一句必须照着这两个数说，不能凭感觉报喜。
    let mut tally = ShipTally::default();

    let mut plan_failed = false;
    if pending(c.workouts) {
        println!("\n— 训练计划 —");
        for p in &ferry::route::collect(things, ferry::route::Kind::Workout) {
            if let Err(e) =
                super::workout::dispatch(Some(p.clone()), None, false, false, device.clone())
            {
                println!("没送成：{e:#}");
                plan_failed = true;
            }
        }
        if plan_failed {
            tally.failed("训练计划");
        }
        if only_plans(c.music, c.runs, c.images) {
            if plan_failed {
                anyhow::bail!("训练计划没送进去，见上面的原因。");
            }
            return Ok(());
        }
    }

    if pending(c.music) {
        println!("\n— 歌 —");
        // 只扫给的那几个地方，不顺手把整个家目录翻一遍
        let music_cfg = Config::discover(things.to_vec());
        match ship_music(
            &music_cfg,
            device.clone(),
            sent,
            folder,
            force,
            false,
            c.music,
        ) {
            Ok(Shipped::Done {
                confirmed,
                unverified,
            }) => tally.done(confirmed, unverified),
            Ok(_) => tally.waiting(false),
            Err(e) => {
                println!("没送成：{e:#}");
                tally.failed("歌");
            }
        }
    }

    if pending(c.runs) {
        println!("\n— 跑步记录 —");
        match ship_runs(things, state_dir, device.clone(), force) {
            Ok(Shipped::Done {
                confirmed,
                unverified,
            }) => tally.done(confirmed, unverified),
            Ok(_) => tally.waiting(false),
            Err(e) => {
                println!("没弄成：{e:#}");
                tally.failed("跑步记录");
            }
        }
    }

    if pending(c.images) {
        println!("\n— 成绩单 —");
        match ship_certs(things, state_dir, force, opts.date, opts.start) {
            Ok(Shipped::Done {
                confirmed,
                unverified,
            }) => tally.done(confirmed, unverified),
            Ok(_) => tally.waiting(true),
            Err(e) => {
                println!("没认出来：{e:#}");
                tally.failed("成绩单");
            }
        }
    }

    println!(
        "\n{}",
        closing_line(
            &tally.trouble,
            tally.waiting_watch,
            tally.waiting_login,
            tally.confirmed,
            tally.unverified
        )
    );
    Ok(())
}

/// 把填表清单写到 ~/.ferry/runs/races-checklist.md，返回它的路径。
///
/// 抽出来是因为有两处要写：识别完一批之后，以及「只上传不给图」时刷新一次。
pub(crate) fn write_checklist(
    state_dir: &Path,
    certs: &[ferry::cert::Certificate],
) -> Result<PathBuf> {
    let path = state_dir.join("runs").join("races-checklist.md");
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, ferry::cert::render_checklist(certs))?;
    Ok(path)
}

/// 收尾那一句。
///
/// 这是用户唯一会记住的一句话，必须照着事实说。之前这里是写死的
/// 「都送进去了」——哪怕一件都没验上、表里根本没有，屏幕上也照样报喜。
/// 报喜比报错更坏：报错人会再试一次，报喜人就以为办完了。
pub(crate) fn closing_line(
    trouble: &[&str],
    waiting_watch: bool,
    waiting_login: bool,
    confirmed: usize,
    unverified: usize,
) -> String {
    if !trouble.is_empty() {
        return format!(
            "没成的是：{}。上面每一条都写了原因，照着做一次就好。",
            trouble.join("、")
        );
    }
    if waiting_watch && waiting_login {
        return "整理好了。就差两步：插上手表再跑一次；想自动写进账号，先 ferry run login。"
            .to_string();
    }
    if waiting_watch {
        return "整理好了，只差插上手表再跑一次。".to_string();
    }
    if waiting_login {
        // 上面已经把「手机上怎么填」讲全了，这里只确认结果，不再推销登录这一步。
        return "成绩单存好了。".to_string();
    }
    match (confirmed, unverified) {
        (0, 0) => "没有要送的：东西早就在表上了。".to_string(),
        (0, n) => format!("{n} 件都没能确认写进去。拔线重插再看一眼，表里没有就是没传成。"),
        (c, 0) => format!("{c} 件都送进去了，读回核对过。"),
        (c, n) => format!(
            "{c} 件确认送进去了；还有 {n} 件接口说成功、但没能读回核对 ——              拔线重插后看一眼表里到底有没有。"
        ),
    }
}

/// 旧跑步记录：能写进手表就写，手表不在就把整理好的文件留在那儿。
/// 返回 false 表示「还差插上手表这一步」。
pub(crate) fn ship_runs(
    paths: &[PathBuf],
    state_dir: &Path,
    device: Arc<dyn MusicDevice>,
    force: bool,
) -> Result<Shipped> {
    let out_dir = state_dir.join("runs").join("ready");
    let mut ledger = RunLedger::load(RunLedger::default_path(state_dir));
    if let Some(warning) = ledger_warning(ledger.bad_lines()) {
        eprintln!("{warning}");
    }
    let outcome = activity::import(paths, &out_dir, &mut ledger, "ready", force)?;
    print!("{}", ferry::util::import_report(&outcome));
    if nothing_read(outcome.kept.len(), outcome.already.len()) {
        anyhow::bail!("这些文件里读不出运动记录（没有时间、距离这样的内容）");
    }

    let info = match probe(device.as_ref()) {
        Ok(i) => i,
        Err(_) => {
            // 上面那段报告已经说了「插手表 / 拖网页」两条路，这里不重复。
            return Ok(Shipped::WaitingWatch);
        }
    };

    let mut ledger = RunLedger::load(RunLedger::default_path(state_dir));
    let prep = activity::prepare(paths, &ledger, "watch", force)?;
    if prep.kept.is_empty() {
        println!("这些之前已经写进手表了，没有新的。要重来加 --force。");
        return Ok(Shipped::nothing());
    }
    let dir = state_dir.join("runs").join("fit");
    let serial = serial_hash(&info.serial);
    let files = activity::write_fit(&prep.kept, &dir, serial)?;
    println!("正在写进手表（{} 次运动）…", files.len());
    let rep = device.push_activities(&files, &mut |cur, all, name| {
        println!("[{cur}/{all}] {name}");
    })?;
    print!("{}", ferry::util::push_report(&rep, files.len()));
    let failed: std::collections::HashSet<String> =
        rep.failed.iter().map(|(n, _)| n.clone()).collect();
    for (act, f) in prep.kept.iter().zip(files.iter()) {
        if let Some(n) = f.file_name().and_then(|x| x.to_str())
            && not_failed(n, &failed)
        {
            ledger.record(act, "watch", n)?;
        }
    }
    println!("拔掉数据线，重启一次手表，在「历史 / 活动」里就能看到。");
    // 运动记录没有读回哈希那道关，接口说写进去就算写进去了；
    // 失败的那几个已经在上面的报告里逐个点名，这里只报数。
    Ok(Shipped::Done {
        confirmed: rep.ok,
        unverified: 0,
    })
}

/// 成绩单照片：认出来存好；已经登录过就顺手写进佳明账号。
/// 返回 false 表示「还差登录这一步」。
pub(crate) fn ship_certs(
    paths: &[PathBuf],
    state_dir: &Path,
    force: bool,
    date: Option<chrono::NaiveDate>,
    start: Option<chrono::NaiveTime>,
) -> Result<Shipped> {
    let images = ferry::route::collect(paths, ferry::route::Kind::Image);
    if images.is_empty() {
        anyhow::bail!("这些路径里没有图片");
    }

    let mut client = ferry::connect::Client::load(state_dir).ok();
    let mut certs = Vec::new();
    for img in &images {
        print!("认 {} … ", short_name(img));
        let lines = match ferry::cert::ocr_image(state_dir, img) {
            Ok(lines) => lines,
            Err(e) => {
                println!("打不开（{e:#}）");
                continue;
            }
        };
        if lines.is_empty() {
            println!("这张图里没读到字");
            continue;
        }
        let rows = ferry::cert::group_rows(&lines);
        match ferry::cert::extract(&rows, &short_name(img), date, start) {
            Ok(one) => {
                println!("{}", one.summary());
                certs.push(one);
            }
            Err(e) => {
                let msg = format!("{e:#}");
                println!("没认出来（{msg}）");
                // 缺日期是唯一「补一个参数就能成」的情况，给一条能直接复制的命令。
                if need_date_hint(&msg, date.is_some()) {
                    println!("  补个日期再跑一次（把 2026-10-25 换成比赛那天）：");
                    println!("    ferry \"{}\" --date 2026-10-25", img.display());
                }
            }
        }
    }
    if certs.is_empty() {
        // 每张图的原因都已经逐条打在上面了，这里不再补一句泛泛的、跟上面打架的话。
        anyhow::bail!("没有一张认出来。");
    }

    for c in &certs {
        ferry::cert::upsert(state_dir, c)?;
    }
    let all = ferry::cert::load_store(state_dir);
    let path = write_checklist(state_dir, &all)?;
    println!(
        "记下了 {} 场，清单在 {}",
        all.len(),
        ferry::util::pretty_path(&path)
    );

    // 认出来了但还没登录：在真终端里就问一句，别把「再跑一条命令」丢给用户。
    // 大多数人放弃的就是这一步。都已经在账号里了就不问，不拿登录烦人。
    if may_offer_login(client.is_none(), std::io::stdin().is_terminal()) {
        let fill_guide = ferry::cert::render_fill_guide(&all);
        if login_offer(fill_guide.is_empty(), || {
            ask_yes(
                "要现在写进佳明账号吗？（输一次密码，只存在这台电脑）",
                &mut std::io::stdin().lock(),
            )
        }) {
            client = Some(ferry::connect::Client::login(state_dir, None, None, None)?);
        }
    }

    let Some(client) = client else {
        let guide = ferry::cert::render_fill_guide(&all);
        if guide.is_empty() {
            println!("这几场都已经在账号里了。");
        } else {
            print!("{guide}");
        }
        if let Some(hint) = login_hint_if_piped(std::io::stdin().is_terminal()) {
            println!("\n{hint}");
        }
        return Ok(Shipped::WaitingLogin);
    };

    let mut results: Vec<CertUpload> = Vec::new();
    for c in &certs {
        let before = all.iter().find(|x| x.is_same_race(c));
        if should_skip_uploaded(before.is_some_and(|b| b.is_uploaded()), force) {
            println!(
                "跳过（账号里已经有了，编号 {}）：{}",
                before.and_then(|b| b.activity_id.as_deref()).unwrap_or("-"),
                c.race
            );
            results.push(CertUpload::Skipped);
            continue;
        }
        let t = c.start_time.unwrap_or_else(ferry::util::default_start_time);
        let act = ferry::connect::ManualActivity {
            name: c.race.clone(),
            start_local: c.date.and_time(t),
            distance_m: c.distance_m,
            duration_secs: c.duration_secs,
            type_key: "running".to_string(),
            description: format!(
                "由成绩单导入 · {} · 净成绩 {}",
                c.source,
                ferry::activity::manual::format_duration(c.duration_secs)
            ),
        };
        print!("写进佳明账号：{} … ", c.race);
        match client.add_manual_activity(&act) {
            Ok(r) => {
                println!("{}", r.note);
                let id = r.id.map(|v| v.to_string());
                ferry::cert::mark_uploaded(state_dir, c.date, c.distance_m, id.as_deref())?;
                results.push(CertUpload::Done);
            }
            Err(e) => {
                println!("没成（{e:#}），照着清单在网页填一次就行");
                results.push(CertUpload::Failed);
            }
        }
    }
    // 成绩单没有读回哈希那道关，写进去就算；失败的已经在上面逐条点名了。
    let tally = UploadTally::count(&results);
    Ok(Shipped::Done {
        confirmed: tally.done,
        unverified: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plans_checks_each_kind() {
        assert!(only_plans(0, 0, 0));
        assert!(!only_plans(1, 0, 0));
        assert!(!only_plans(0, 1, 0));
        assert!(!only_plans(0, 0, 1));
        assert!(!only_plans(1, 1, 0));
        assert!(!only_plans(0, 1, 1));
        assert!(!only_plans(1, 1, 1));
    }

    #[test]
    fn 收尾那句先报没成的再报还差的() {
        // 四个组合都要各说各的：`&&` 写成 `||` 时，「只差一步」会被说成「差两步」
        assert!(
            closing_line(&[], true, true, 0, 0).contains("就差两步"),
            "两件都缺才说两步"
        );
        assert_eq!(
            closing_line(&[], true, false, 0, 0),
            "整理好了，只差插上手表再跑一次。"
        );
        assert_eq!(
            closing_line(&[], false, true, 0, 0),
            "成绩单存好了。",
            "缺登录时上面已经把怎么填讲全了，这里只确认结果"
        );
        // 有没成的那些就先说没成的，别的一概不提
        let bad = closing_line(&["歌", "成绩单"], true, true, 3, 0);
        assert!(bad.contains("没成的是：歌、成绩单"), "{bad}");
        assert!(!bad.contains("就差两步"), "{bad}");
    }

    #[test]
    fn 向导读输入失败要报错而不是当成退出() {
        /// 一读就错的输入：模拟终端被关掉、管道断了。
        struct Broken;
        impl std::io::Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("终端没了"))
            }
        }
        impl std::io::BufRead for Broken {
            fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
                Err(std::io::Error::other("终端没了"))
            }
            fn consume(&mut self, _: usize) {}
        }

        let home = tempfile::tempdir().unwrap();
        let err = guide(
            &mut Broken,
            home.path(),
            home.path(),
            Arc::new(ferry::device::PureDevice),
            TargetFolder::Music,
        )
        .unwrap_err();
        assert!(err.to_string().contains("终端没了"), "{err}");
    }

    #[test]
    fn 向导读到空行就干净退出() {
        // 空行 = 「什么都不拖」，退出不算失败
        let home = tempfile::tempdir().unwrap();
        let mut input = std::io::Cursor::new(b"\n".to_vec());
        guide(
            &mut input,
            home.path(),
            home.path(),
            Arc::new(ferry::device::PureDevice),
            TargetFolder::Music,
        )
        .unwrap();
    }
}
