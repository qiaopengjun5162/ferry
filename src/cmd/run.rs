//! `ferry run …` 的所有子命令：整理、写表、直传、登录、成绩单、核对、删除。
//!
//! 这一层只负责「把人话参数变成一次次调用」，真正干活的在 lib 里。
//! 每个失败都要给出下一条能照抄的命令，别让人卡在报错里。

use crate::RunCmd;
use crate::RunOptions;
use crate::cmd::ship::write_checklist;
use crate::cmd::summary::{
    CertUpload, UploadTally, accepted_note, bad_lines_report, check_tally, check_window, days_ago,
    hits_note, ledger_warning, need_date_hint, not_failed, others_note, rm_left, rm_preview,
    sent_ok, should_login, should_rewrite_checklist, should_skip_uploaded, since_days_inclusive,
    store_only_run, tally_channels, wants_upload_only,
};
use crate::cmd::util::{
    ask_for_watch, client_or_login, read_activities, report_prepare, serial_hash, short_name,
};
use anyhow::{Context, Result};
use ferry::MusicDevice;
use ferry::activity::{self, RunLedger};
use ferry::device::probe;
use std::path::Path;
use std::sync::Arc;

pub(crate) fn dispatch(
    action: RunCmd,
    state_dir: &Path,
    opts: &RunOptions,
    race: &Option<String>,
    device: Arc<dyn MusicDevice>,
) -> Result<()> {
    match action {
        RunCmd::Import { paths, out } => {
            if paths.is_empty() {
                anyhow::bail!("告诉我要整理哪个文件夹，例如：ferry run import ~/Downloads/咕咚");
            }
            let out_dir = out.unwrap_or_else(|| state_dir.join("runs").join("ready"));
            let mut ledger = RunLedger::load(RunLedger::default_path(state_dir));
            if let Some(warning) = ledger_warning(ledger.bad_lines()) {
                eprintln!("{warning}");
            }
            let outcome = activity::import(&paths, &out_dir, &mut ledger, "ready", opts.force)?;
            print!("{}", ferry::util::import_report(&outcome));
            if outcome.kept.is_empty() {
                if outcome.already.is_empty() {
                    return Err(anyhow::anyhow!("没有可导入的运动记录"));
                }
                println!("这些都是之前导过的，没有新增。要重新生成，加 --force。");
            }
        }
        RunCmd::Watch { paths } => {
            if paths.is_empty() {
                anyhow::bail!("告诉我要导哪些文件，例如：ferry run watch ~/Downloads/咕咚");
            }
            let info = probe(device.as_ref()).map_err(ask_for_watch)?;
            // 先用人话说清认出了哪块表。紧接着 libmtp 会把同一件事用英文
            // 再打一遍（`Device 0 (VID=...) is a ...`，那是它自己 print 的，
            // 拦不住），有了这行在前，用户看到那行英文不会以为出了错。
            println!(
                "认出手表：{} · 剩余 {} 可用",
                info.name,
                ferry::util::human(info.free)
            );
            let mut ledger = RunLedger::load(RunLedger::default_path(state_dir));
            let prep = activity::prepare(&paths, &ledger, "watch", opts.force)?;
            let outcome_like = report_prepare(&prep);
            if prep.kept.is_empty() {
                println!("没有需要写进手表的运动记录（{outcome_like}）");
                return Ok(());
            }
            let dir = state_dir.join("runs").join("fit");
            let serial = serial_hash(&info.serial);
            let files = activity::write_fit(&prep.kept, &dir, serial)?;
            println!("为 {} 次运动生成 FIT，开始写入手表…", files.len());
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
            println!("\n拔掉数据线，把手表重启一次，然后在「历史 / 活动」里就能看到这些记录了。");
        }
        RunCmd::Connect { paths, dry_run } => {
            if paths.is_empty() {
                anyhow::bail!("告诉我要传哪些文件，例如：ferry run connect ~/.ferry/runs/ready");
            }
            let mut ledger = RunLedger::load(RunLedger::default_path(state_dir));
            let prep = activity::prepare(&paths, &ledger, "connect", opts.force)?;
            println!(
                "待上传：{} 次运动（{}）",
                prep.kept.len(),
                report_prepare(&prep)
            );
            if prep.kept.is_empty() {
                return Ok(());
            }
            if dry_run {
                for a in prep.kept.iter().take(30) {
                    println!("  将上传  {}  ← {}", a.brief(), a.source.display());
                }
                println!("\n这是预演，什么都没传。去掉 --dry-run 才真的上传。");
                return Ok(());
            }
            let dir = state_dir.join("runs").join("ready");
            let written = activity::write_ready(&prep.kept, &dir)?;
            let client = client_or_login(state_dir)?;
            let rep = client.upload_files(&written, &mut |cur, all, name| {
                println!("[{cur}/{all}] {name}");
            })?;
            println!(
                "\n上传完成：成功 {} 个，失败 {} 个，跳过 {} 个（已存在）",
                rep.ok,
                rep.failed.len(),
                rep.skipped
            );
            if let Some(note) = accepted_note(rep.accepted) {
                println!("{note}");
            }
            for (name, why) in &rep.failed {
                println!("  失败  {name} —— {why}");
            }

            // 没报错的那些才值得核对。核对是硬证据：列表里真出现了、
            // 编号是多少；光看接口回话不算数。
            let failed_names: std::collections::HashSet<&str> =
                rep.failed.iter().map(|(n, _)| n.as_str()).collect();
            let sent: Vec<(activity::Activity, std::path::PathBuf)> = prep
                .kept
                .iter()
                .zip(written.iter())
                .filter(|(_, f)| sent_ok(f, &failed_names))
                .map(|(a, f)| (a.clone(), f.clone()))
                .collect();
            if sent.is_empty() {
                return Ok(());
            }
            let acts: Vec<activity::Activity> = sent.iter().map(|(a, _)| a.clone()).collect();
            let conf = client.confirm(&acts)?;
            for (i, id) in &conf.hits {
                println!("  已确认  {}  · 编号 {id}", acts[*i].brief());
            }
            if conf.missing.is_empty() {
                println!("核对通过：{} 场都已在 Connect 里查到", conf.hits.len());
            } else {
                println!(
                    "\n还有 {} 场没在 Connect 里查到（佳明可能还在处理）：",
                    conf.missing.len()
                );
                for i in &conf.missing {
                    println!("  {}", acts[*i].brief());
                }
                println!("过几分钟跑 ferry run check 再看一眼。");
            }
            // 账本只记「真的查到了」的，没查到的不记，下次还会重传。
            for (i, _) in &conf.hits {
                let (act, f) = &sent[*i];
                if let Some(n) = f.file_name().and_then(|x| x.to_str()) {
                    ledger.record(act, "connect", n)?;
                }
            }
            if let Some(note) = hits_note(conf.hits.len()) {
                println!("{note}");
            }
        }
        RunCmd::Login {
            user,
            region,
            password_stdin,
        } => {
            let password = if password_stdin {
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                Some(line.trim_end_matches(['\r', '\n']).to_string())
            } else {
                None
            };
            let client = ferry::connect::Client::login(state_dir, user, region, password)?;
            println!(
                "登录成功：{}（{}）",
                client.display_name(),
                client.region_label()
            );
            println!("账号数据页：{}", client.base_url());
            println!("登录态已存在 ~/.ferry/connect.json，下次不用再登。");
        }
        RunCmd::Manual { file, out } => {
            let text = match file {
                Some(p) => {
                    let bytes =
                        std::fs::read(&p).with_context(|| format!("读不了 {}", p.display()))?;
                    ferry::activity::manual::decode_text(&bytes)
                }
                None => {
                    println!("把咕咚里的记录一行一条粘进来，粘完按 Ctrl-D 结束。");
                    println!("例：2025-03-16 07:40 跑步 10.00 km 1:02:30");
                    println!("   2025-04-02 06:10 半程马拉松 21.10km 1小时52分30秒\n");
                    std::io::read_to_string(std::io::stdin())?
                }
            };

            let parsed = ferry::activity::manual::parse(&text);
            if let Some(report) = bad_lines_report(&parsed.bad) {
                print!("{report}");
            }
            if parsed.runs.is_empty() {
                return Err(anyhow::anyhow!(
                    "一条都没认出来。每行至少要有「日期 + 距离 + 时长」，例：2025-03-16 07:40 跑步 10km 1:02:30"
                ));
            }

            let md = ferry::activity::manual::render(&parsed.runs);
            let path = out.unwrap_or_else(|| state_dir.join("runs").join("manual-checklist.md"));
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, &md)?;

            let total_km: f64 = parsed.runs.iter().map(|r| r.km()).sum();
            let total_secs: u32 = parsed.runs.iter().map(|r| r.duration_secs).sum();
            println!(
                "清单生成好了：{} 条，合计 {} km，{}。",
                parsed.runs.len(),
                ferry::activity::model::km_number(total_km),
                ferry::activity::manual::format_duration(total_secs)
            );
            println!("存在：{}", path.display());
            println!(
                "\n打开它，按顺序往 Connect 里填就行：{}。",
                activity::manual::WEB_FILL_STEPS
            );
        }
        RunCmd::Cert {
            images,
            text,
            upload,
            dry_run,
        } => {
            let (date, start) = (opts.date, opts.start);
            let mut certs: Vec<ferry::cert::Certificate> = Vec::new();

            // 竖排标题的证书，识别器只能捡到「嘉峪关」「长城马拉松」这样的碎片，
            // 拼不出完整名字。给了 --race 就以人给的为准，别让机器猜的名字
            // 写进 Connect——名字错了比没认出来更难发现。
            let fix_race = |c: &mut ferry::cert::Certificate| {
                if let Some(name) = race {
                    c.race = name.clone();
                }
            };

            // 只上传、不给图时先把清单刷一遍：清单是本地的，用不着登录。
            // 把「先登录」挡在前面，会让人打开清单看到的还是上一次的填表路径。
            if wants_upload_only(upload, dry_run, images.is_empty(), text.is_none()) {
                let stored = ferry::cert::load_store(state_dir);
                if should_rewrite_checklist(&stored) {
                    write_checklist(state_dir, &stored)?;
                }
            }

            // 先确认登录态：不然认完一堆图、清单都写好了才发现没登录，白等一场
            let client = if should_login(upload, dry_run) {
                Some(client_or_login(state_dir)?)
            } else {
                None
            };

            if let Some(t) = &text {
                let bytes = std::fs::read(t).with_context(|| format!("读不了 {}", t.display()))?;
                let raw = ferry::activity::manual::decode_text(&bytes);
                let rows: Vec<String> = raw
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect();
                let mut one = match ferry::cert::extract(&rows, &short_name(t), date, start) {
                    Ok(v) => v,
                    Err(e) => {
                        let msg = format!("{e:#}");
                        if need_date_hint(&msg, date.is_some()) {
                            anyhow::bail!(
                                "{msg}\n\n补个日期再跑一次（把 2026-10-25 换成比赛那天）：\n  ferry run cert --text \"{}\" --date 2026-10-25",
                                t.display()
                            );
                        }
                        return Err(e);
                    }
                };
                fix_race(&mut one);
                println!("认出：{}", one.summary());
                certs.push(one);
            }

            for img in &images {
                println!("正在识别 {} …", img.display());
                let lines = ferry::cert::ocr_image(state_dir, img)?;
                if lines.is_empty() {
                    println!("  这张图里没读到文字，跳过");
                    continue;
                }
                let rows = ferry::cert::group_rows(&lines);
                match ferry::cert::extract(&rows, &short_name(img), date, start) {
                    Ok(mut one) => {
                        fix_race(&mut one);
                        println!("  ✓ {}", one.summary());
                        certs.push(one);
                    }
                    Err(e) => {
                        let msg = format!("{e:#}");
                        println!("  ✗ {} —— {msg}", img.display());
                        // 证书爱把日期盖在红章底下，红字 OCR 读不出来。认不出日期
                        // 时得当场告诉人怎么办，不然只知道「没日期」，不知道下一步。
                        if need_date_hint(&msg, date.is_some()) {
                            println!(
                                "      很多证书把日期盖在红章里，机器读不出来。\
                             查一下官方赛期，补上再跑一次：\n  \
                             ferry run cert --date 2026-04-19 --start 07:30 \"{}\"",
                                img.display()
                            );
                        }
                    }
                }
            }

            if certs.is_empty() {
                // `ferry run cert --upload`：不给图片，就是把之前认出来的那几场写进去
                if store_only_run(upload, images.is_empty(), text.is_none()) {
                    certs = ferry::cert::load_store(state_dir);
                    if certs.is_empty() {
                        return Err(anyhow::anyhow!(
                            "还没有认过任何成绩单。先跑 ferry run cert <成绩单图片>"
                        ));
                    }
                    println!("不再识别，把已经认出来的 {} 场写进 Connect：", certs.len());
                    for c in &certs {
                        println!("  · {}", c.summary());
                    }
                } else {
                    return Err(anyhow::anyhow!(
                        "一张都没认出来。确认图片里能看清「日期、项目、净计时成绩」这三样"
                    ));
                }
            }
            if dry_run {
                println!("\n（--dry-run：只识别，没保存也没上传）");
                for c in &certs {
                    println!("{}", c.summary());
                }
                return Ok(());
            }

            for c in &certs {
                ferry::cert::upsert(state_dir, c)?;
            }
            let all = ferry::cert::load_store(state_dir);
            let path = write_checklist(state_dir, &all)?;
            println!("\n清单已更新：{}（累计 {} 场）", path.display(), all.len());

            if let Some(client) = client {
                // 以磁盘上的状态为准：这次刚识别的记录里没有「已写入」，
                // 但同一场上次可能已经传过了，不能再传一遍。
                let known = ferry::cert::load_store(state_dir);
                let mut results: Vec<CertUpload> = Vec::new();
                for c in &certs {
                    let before = known.iter().find(|x| x.is_same_race(c));
                    if should_skip_uploaded(before.is_some_and(|b| b.is_uploaded()), opts.force) {
                        let id = before.and_then(|b| b.activity_id.as_deref()).unwrap_or("-");
                        println!(
                            "跳过（已在 Connect 里，编号 {id}）：{} {}",
                            c.date.format("%Y-%m-%d"),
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
                    print!("写入 Connect：{} … ", c.race);
                    match client.add_manual_activity(&act) {
                        Ok(r) => {
                            println!("{}", r.note);
                            let id = r.id.map(|v| v.to_string());
                            ferry::cert::mark_uploaded(
                                state_dir,
                                c.date,
                                c.distance_m,
                                id.as_deref(),
                            )?;
                            results.push(CertUpload::Done);
                        }
                        Err(e) => {
                            println!("失败（{e:#}）");
                            results.push(CertUpload::Failed);
                        }
                    }
                }

                let tally = UploadTally::count(&results);
                if tally.rewrite_checklist() {
                    let fresh = ferry::cert::load_store(state_dir);
                    std::fs::write(&path, ferry::cert::render_checklist(&fresh))?;
                }
                println!("\n{}", tally.line());
                if let Some(next) = tally.next_step(&ferry::util::pretty_path(&path)) {
                    println!("{next}");
                }
            } else {
                println!("想直接写进 Connect：加 --upload（需先 ferry run login）");
            }
        }
        RunCmd::Key { key } => {
            let key = match key {
                Some(k) => k,
                None => rpassword::prompt_password("粘贴佳明 Personal API 密钥（输入时不显示）: ")
                    .context("读取密钥失败")?,
            };
            ferry::personal::Client::save_key(state_dir, &key)?;
            println!(
                "密钥已保存：{}",
                ferry::personal::key_path(state_dir).display()
            );

            let mut client = ferry::personal::Client::open(state_dir)?;
            let today = chrono::Local::now().date_naive();
            let since = days_ago(today, 30);
            let acts = client.activities(since, today)?;
            println!("验证通过：近 30 天读到 {} 条活动。", acts.len());
            println!("\n下一步可以跑：ferry run check（核对成绩单里的比赛是否已录入）");
        }
        RunCmd::Check { from, to } => {
            let certs = ferry::cert::load_store(state_dir);
            if certs.is_empty() {
                return Err(anyhow::anyhow!(
                    "还没有成绩单记录。先跑 ferry run cert <成绩单图片>，再来核对"
                ));
            }
            let earliest = certs
                .iter()
                .map(|c| c.date)
                .min()
                .context("成绩单里没有可用日期")?;
            let latest = certs
                .iter()
                .map(|c| c.date)
                .max()
                .context("成绩单里没有可用日期")?;
            let (from_d, to_d) = check_window(earliest, latest, from.as_deref(), to.as_deref())?;

            // 两条通道：有官方只读密钥就走官方的（最稳）；没有就退回登录态
            // ——刚写完活动的人一定有登录态，不该为了核对再去配一把钥匙。
            let (channel, acts) = read_activities(state_dir, from_d, to_d)?;
            let rows = ferry::personal::reconcile(&certs, &acts);
            println!(
                "\n核对通道：{channel} · {} ~ {} · 这段时间共有 {} 条活动\n",
                from_d.format("%Y-%m-%d"),
                to_d.format("%Y-%m-%d"),
                acts.len()
            );
            let missing = rows.iter().filter(|r| r.found.is_none()).count();
            for r in &rows {
                let head = format!("{} {}", r.cert.date.format("%Y-%m-%d"), r.cert.race);
                match &r.found {
                    Some(a) => println!(
                        "  ✓ {head}\n      Connect 里已有：{} · {} km · {} · 编号 {}",
                        a.clock(),
                        ferry::activity::model::km_number(a.km()),
                        ferry::activity::manual::format_duration(a.duration_secs as u32),
                        a.id
                    ),
                    None => println!("  ✗ {head}\n      还没录入"),
                }
            }

            let (ok, need_help) = check_tally(rows.len(), missing);
            println!("\n{ok}/{} 场已经在 Connect 里。", rows.len());
            if need_help {
                println!(
                    "还差的这几场：{}，\n\
                 照 {} 里那张表填，填完再跑一次 ferry run check 确认。",
                    activity::manual::WEB_FILL_STEPS,
                    state_dir.join("runs/races-checklist.md").display()
                );
            }
        }
        RunCmd::List { days } => {
            let days = days.max(1);
            let today = chrono::Local::now().date_naive();
            let from_d = since_days_inclusive(today, days);
            let (channel, mut acts) = read_activities(state_dir, from_d, today)?;
            // 新的在前，和手机 App 里翻历史一个顺序
            acts.sort_by(|a, b| b.start_local.cmp(&a.start_local));
            println!(
                "\n看的是 {} ~ {}（最近 {days} 天）· {channel}\n",
                from_d.format("%Y-%m-%d"),
                today.format("%Y-%m-%d")
            );
            if acts.is_empty() {
                println!("这段时间账号里一条活动都没有。");
                return Ok(());
            }

            // 手里只有两个答案：「这条是我导的（走哪条路）」和「不是我导的」。
            // 用户问「这条哪来的」，ferry 能答的就这么多，别假装知道更多——
            // 佳明的 isManualActivity 区分不出这两件事（ferry 自己传的马拉松也是 true）。
            let ledger = RunLedger::load(RunLedger::default_path(state_dir));
            let mut mine = 0usize;
            for a in &acts {
                println!("  {}", activity_line(a));
                if let Some(r) = ledger
                    .records()
                    .iter()
                    .find(|r| ferry::connect::ledger_matches(r, a))
                {
                    mine += 1;
                    println!("      ↑ {}", origin(&r.channel));
                }
            }
            println!("\n共 {} 条，ferry 导过 {mine} 条。", acts.len());
            if let Some(note) = others_note(acts.len(), mine, ledger.is_empty()) {
                println!("{note}");
            }
            println!("要删掉其中某一条：ferry run rm <编号>（先预览，加 --yes 才真删）");
        }
        RunCmd::Rm { ids, yes, backup } => {
            let client = ferry::connect::Client::load(state_dir)?;
            let dir = backup.unwrap_or_else(|| state_dir.join("deleted"));

            // 先一条条读清楚：读不到的不进删除名单，宁可少删也不要删错
            let mut cards = Vec::new();
            for id in &ids {
                match client.activity(*id) {
                    Ok(c) => cards.push(c),
                    Err(e) => println!("  跳过编号 {id}：{e}"),
                }
            }
            if cards.is_empty() {
                println!("没有可删的记录，什么都没动。");
                return Ok(());
            }

            println!("\n要删的是这几条：");
            for c in &cards {
                let tag = if c.looks_like_real_run() {
                    "   ⚠ 像真实跑步"
                } else {
                    ""
                };
                println!("  {}{tag}", c.line());
            }
            if cards.iter().any(|c| c.looks_like_real_run()) {
                println!(
                    "\n⚠ 标了「像真实跑步」的那几条（3 公里以上、15 分钟以上），\n  \
                 删了在 Connect 里就找不回来，也可能是你真正想留的记录。"
                );
            }

            if let Some(preview) = rm_preview(yes, &ids) {
                println!("{preview}");
                return Ok(());
            }

            let mut deleted: Vec<bool> = Vec::new();
            for c in &cards {
                // 先备份，再删。备份写不下来就不删——删是不可逆的，宁可留个原件。
                let path = dir.join(format!("{}.json", c.id));
                let saved = std::fs::create_dir_all(&dir)
                    .map_err(|e| format!("建不了备份目录 {}：{e}", dir.display()))
                    .and_then(|_| {
                        serde_json::to_string_pretty(&c.raw)
                            .map_err(|e| format!("备份转不成 JSON：{e}"))
                    })
                    .and_then(|text| {
                        std::fs::write(&path, text)
                            .map_err(|e| format!("备份写不进去 {}：{e}", path.display()))
                    });
                if let Err(why) = saved {
                    println!("  ✗ 编号 {}：{why}；没有删", c.id);
                    continue;
                }
                let done = match client.delete_activity(c.id) {
                    Ok(()) => {
                        println!("  ✓ 已删 {}", c.line());
                        true
                    }
                    Err(e) => {
                        println!("  ✗ 编号 {}：{e}", c.id);
                        false
                    }
                };
                deleted.push(done);
            }
            let ok = deleted.iter().filter(|done| **done).count();
            println!(
                "\n删掉 {ok}/{} 条。详情备份在：{}",
                cards.len(),
                dir.display()
            );
            if rm_left(ok, cards.len()) {
                println!("没删掉的那几条还在 Connect 里，可以再跑一次。");
            }
        }
        RunCmd::Brief {
            paths,
            samples,
            max_splits,
            out,
        } => {
            use ferry::activity::brief::{self, BriefOptions};
            let opts = BriefOptions {
                sample_every: samples.unwrap_or(0),
                max_splits: max_splits.unwrap_or(20),
            };
            // 展开文件夹：复用的扫描入口，但不碰去重账本——喂回 AI 要看真实跑的，
            // 传过的记录也该能再导出。
            let scan = activity::scan_inputs(&paths);
            let mut briefer = Vec::new();
            for p in &scan.files {
                match activity::parse_file(p) {
                    Ok(acts) => briefer.extend(acts),
                    Err(e) => eprintln!("跳过 {}：{e}", p.display()),
                }
            }
            if briefer.is_empty() {
                anyhow::bail!("没读到运动记录。给 GPX / TCX / FIT 文件或文件夹。");
            }
            let lines: Vec<String> = briefer
                .iter()
                .map(|a| {
                    brief::to_json(&brief::brief(a, opts))
                        .unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"))
                })
                .collect();
            let text = if lines.len() == 1 {
                lines[0].clone()
            } else {
                format!("[{}]", lines.join(","))
            };
            match out {
                Some(p) => {
                    std::fs::write(&p, format!("{text}\n"))
                        .with_context(|| format!("写摘要失败：{}", p.display()))?;
                    println!("写了 {} 条摘要到 {}", briefer.len(), p.display());
                }
                None => println!("{text}"),
            }
        }
        RunCmd::Playlist { paths, name, out } => {
            use ferry::plan::sanitize_remote_name;
            let cfg = ferry::Config::discover(paths);
            let (songs, _) = ferry::scan_songs(&cfg);
            if songs.is_empty() {
                anyhow::bail!("没找到歌。给 mp3 / m4a 文件或装着歌的文件夹。");
            }
            let names: Vec<String> = songs
                .iter()
                .map(|s| sanitize_remote_name(&s.name))
                .collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            let text = ferry::playlist::render(&refs);
            let dir = out.unwrap_or_else(|| state_dir.join("playlists"));
            std::fs::create_dir_all(&dir)
                .with_context(|| format!("创建清单目录失败：{}", dir.display()))?;
            let safe = sanitize_remote_name(&name);
            let stem = safe.rsplit_once('.').map_or(safe.as_str(), |(s, _)| s);
            let file = dir.join(format!("{stem}.m3u8"));
            std::fs::write(&file, text)
                .with_context(|| format!("写播放清单失败：{}", file.display()))?;
            println!(
                "写了 {} 首歌的清单：{}（{} 字节，绝对路径 + CRLF）",
                names.len(),
                file.display(),
                std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0)
            );
            println!(
                "注意：如果还要让 Ferry 送这些歌，它会在传之前给每首歌烧新文件名；清单里的名字要对烧完的名字才有效。"
            );
        }
        RunCmd::Metrics { paths, as_of, out } => {
            use chrono::{NaiveDate, Utc};
            let as_of = match as_of {
                Some(text) => NaiveDate::parse_from_str(&text, "%Y-%m-%d")
                    .map_err(|_| anyhow::anyhow!("日期写成 YYYY-MM-DD，例如 2026-12-13"))?,
                None => Utc::now().date_naive(),
            };
            let scan = activity::scan_inputs(&paths);
            let mut acts = Vec::new();
            for p in &scan.files {
                match activity::parse_file(p) {
                    Ok(mut found) => acts.append(&mut found),
                    Err(e) => eprintln!("跳过 {}：{e}", p.display()),
                }
            }
            if acts.is_empty() {
                anyhow::bail!("没读到运动记录。给 GPX / TCX / FIT 文件或文件夹。");
            }
            let report = ferry::coach::summarize(&acts, as_of);
            let text =
                ferry::coach::to_json(&report).map_err(|e| anyhow::anyhow!("整理指标失败：{e}"))?;
            match out {
                Some(p) => {
                    std::fs::write(&p, format!("{text}\n"))
                        .with_context(|| format!("写指标失败：{}", p.display()))?;
                    println!("写了 {} 次运动的指标到 {}", report.activities, p.display());
                }
                None => println!("{text}"),
            }
        }
        RunCmd::Status => {
            let ledger = RunLedger::load(RunLedger::default_path(state_dir));
            if ledger.is_empty() {
                println!("运动账本还是空的。先跑一次 ferry run import <文件夹>。");
                return Ok(());
            }
            println!("运动账本：{} 条记录", ledger.len());
            for (ch, n) in tally_channels(ledger.records().iter().map(|r| r.channel.as_str())) {
                println!("  {ch:<8} {n} 次");
            }
            println!("\n最近 10 条：");
            for r in ledger.records().iter().rev().take(10) {
                let t = chrono::DateTime::from_timestamp(r.start, 0)
                    .map(|d| {
                        d.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M")
                            .to_string()
                    })
                    .unwrap_or_else(|| r.start.to_string());
                println!(
                    "  {t}  {} km  {}  {}",
                    ferry::activity::model::km_number(f64::from(r.distance) / 1000.0),
                    r.name,
                    r.channel
                );
            }
        }
    }
    Ok(())
}

/// 账号里一条活动，压成一行：`2026-11-29 07:10 · 杭州市 跑步 · 1.1119 km · 08:24 · 编号 667520585`
///
/// 只留这几样——用户拿它去 App 里对得上、去 `run rm` 里能点名，就够了。
fn activity_line(a: &ferry::personal::Activity) -> String {
    let when = a
        .date()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "日期未知".to_string());
    let name = a.name.trim();
    let name = if name.is_empty() {
        "（没有名字）"
    } else {
        name
    };
    format!(
        "{when} {} · {name} · {} km · {} · 编号 {}",
        a.clock(),
        ferry::activity::model::km_number(a.km()),
        ferry::activity::manual::format_duration(a.duration_secs.round().max(0.0) as u32),
        a.id
    )
}

/// 账本里的「送去哪儿」翻成人话。三种落点对应三种完全不同的处境：
/// 直传的是 ferry 自己写的，手表那条是同步上来的，ready 那条还得人从网页传。
fn origin(channel: &str) -> String {
    match channel {
        "connect" => "ferry 直传的".to_string(),
        "watch" => "ferry 写进手表后同步上来的".to_string(),
        "ready" => "ferry 整理过，从网页传上去的".to_string(),
        other => format!("ferry 导过（记账方式：{other}）"),
    }
}
