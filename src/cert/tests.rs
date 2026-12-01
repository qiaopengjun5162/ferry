use super::*;

fn rows(text: &str) -> Vec<String> {
    text.lines().map(|s| s.trim().to_string()).collect()
}

#[test]
fn 同一行的标签和数值会拼起来() {
    let lines = vec![
        Line {
            y: 0.258,
            x: 0.302,
            text: "3:52:10".into(),
        },
        Line {
            y: 0.255,
            x: 0.102,
            text: "净计时成绩".into(),
        },
        Line {
            y: 0.822,
            x: 0.417,
            text: "完赛证书".into(),
        },
    ];
    let rows = group_rows(&lines);
    assert_eq!(rows[0], "完赛证书");
    assert_eq!(rows.last().unwrap(), "净计时成绩 3:52:10");
}

#[test]
fn 从证书文字里抠出关键字段() {
    let r = rows(
        "完赛证书
2026兰州马拉松•全程马拉松
参赛号 A10382
选手姓名 乔鹏军
比赛日期 2026年9月20日
起跑时间 07:30
项目 男子全程马拉松 42.195公里
枪声成绩 3:55:41
净计时成绩 3:52:10",
    );
    let c = extract(&r, "cert.png", None, None).unwrap();
    assert_eq!(c.date, NaiveDate::from_ymd_opt(2026, 9, 20).unwrap());
    assert_eq!(
        c.duration_secs,
        3 * 3600 + 52 * 60 + 10,
        "要取净成绩，不是枪声成绩"
    );
    assert!((c.km() - 42.195).abs() < 0.01);
    assert_eq!(c.start_time, NaiveTime::from_hms_opt(7, 30, 0));
    assert_eq!(c.bib.as_deref(), Some("A10382"));
    assert!(c.race.contains("兰州马拉松"), "赛事名：{}", c.race);
}

#[test]
fn 年字被吞掉也能认出日期() {
    // 鄂尔多斯那张证书右下角印的是「2026年9月19日」，
    // OCR 把「年」吞了、左边还多吐一个括号，读成「（20269月19日」。
    assert_eq!(
        find_date("（20269月19日"),
        NaiveDate::from_ymd_opt(2026, 9, 19)
    );
    assert_eq!(
        find_date("202610月25日"),
        NaiveDate::from_ymd_opt(2026, 10, 25),
        "两位月份同样要认"
    );
    assert_eq!(
        find_date("2026年9月19日"),
        NaiveDate::from_ymd_opt(2026, 9, 19),
        "完整写法不能被这条规则带坏"
    );
}

#[test]
fn 数字凑不成日期就不硬凑() {
    assert_eq!(find_date("202613月40日"), None, "13 月 40 日不是日期");
    assert_eq!(find_date("21097-5"), None, "2109 年不像成绩单上的日期");
    assert_eq!(find_date("完赛证书"), None);
}

#[test]
fn 只有半马项目名也能定距离() {
    let r = rows(
        "2026西安马拉松
半程马拉松
净成绩 1:42:05
2026年10月25日",
    );
    let c = extract(&r, "x.png", None, None).unwrap();
    assert!((c.km() - 21.0975).abs() < 0.01);
    assert_eq!(c.duration_secs, 6125);
}

#[test]
fn 真证书_西马_没有印刷日期也不被时速和分段骗到() {
    // 2026 度小满西安马拉松的真实证书，按识别出的行序贴进来。
    // 这张证书三个坑：① 没印日期 ② 印了「平均时速 11.24km/h」
    // ③ 有 5km/21.0975km 分段表 —— 后两条一旦误读，距离就成了 11 公里或 5 公里。
    let r = rows(
        "2026XIAN MARATHON
西安马拉松赛
2026
度小满西安马拉松赛
马拉松项目成绩证书
MARATHON CERTIFICATE
姓名：乔鹏军
参赛号码： C23928
枪时成绩： 03:51:54
净计时成绩：03:45:04
平均配速： 00:05:21/km
平均时速： 11.24km/h
分段成绩（净计时）NET SPLIT TIME
05km 00:24:38 00:24:38
21.0975km 01:48:55
40km 03:33:13
终点 FINISH 03:45:04",
    );
    let err = extract(&r, "ximg.jpg", None, None).unwrap_err();
    // 这里只负责说清「缺什么」；「怎么补」那句可复制的命令由命令行层生成，
    // 因为它才知道真实的文件路径（tests/cli.rs 里断言那一句）。
    assert!(
        format!("{err:#}").contains("没认出比赛日期"),
        "要说清是缺日期：{err:#}"
    );

    let hint = NaiveDate::from_ymd_opt(2026, 10, 25);
    let c = extract(&r, "ximg.jpg", hint, None).unwrap();
    assert!(
        (c.km() - 42.195).abs() < 0.01,
        "不能把时速或分段当距离：{} km",
        c.km()
    );
    assert_eq!(
        c.duration_secs,
        3 * 3600 + 45 * 60 + 4,
        "要取净计时，不是枪时"
    );
    assert_eq!(c.bib.as_deref(), Some("C23928"), "参赛号别切出个「码：」");
    assert_eq!(c.name.as_deref(), Some("乔鹏军"));
    assert!(c.race.contains("度小满西安马拉松赛"), "赛事名：{}", c.race);
    assert!(c.race.starts_with("2026"), "年份要带上：{}", c.race);
}

#[test]
fn 分段表里的距离不会被当成比赛距离() {
    let r = rows(
        "完赛证书
2026年10月25日
马拉松项目
05km 00:24:38 00:24:38
10km 00:49:17 00:24:39
15km 01:14:41 00:25:24
净计时成绩 03:45:04",
    );
    let c = extract(&r, "x.png", None, None).unwrap();
    assert!((c.km() - 42.195).abs() < 0.01, "{} km", c.km());
}

/// 鄂尔多斯半马的真实证书：分段表里「5公里」和它的计时被分到了两行，
/// 那行就只剩一个光秃秃的「5公里」——原来的代码把它当成了整场比赛的距离。
#[test]
fn 真证书_鄂尔多斯_光秃秃的五公里是分段不是赛程() {
    let r = rows(
        "蒙泰・2026
鄂尔多斯半程马拉松
姓名： 乔
项目： 半程组
枪声成绩： 01:41:09
净计时成绩： 01:40:49
分段成绩（Net Split Time）（净计时）
5公里
10公里 00:46:58 00:23:42 Gun Time 名
15公里 01:11:38 00:24:40 性别排名Gender Place
20公里 01:35:43 00:24:05 Net Time 名
01:40:49 00:05:06 枪声成绩 305
赛事总管： RACE DIRECTOR
王鸿宇 （20269月19日",
    );
    // 这行是 OCR 的原样输出：少了「年」字、前面多一个括号。
    // 以前这里必须靠 --date 人肉补，现在应当自己读出来。
    let c = extract(&r, "ordos.jpg", None, None).unwrap();
    assert_eq!(
        c.date,
        NaiveDate::from_ymd_opt(2026, 9, 19).unwrap(),
        "「（20269月19日」要能读成 2026-09-19"
    );
    assert!(
        (c.km() - 21.0975).abs() < 1e-6,
        "半马不是 5 公里：{} km",
        c.km()
    );
    assert_eq!(c.duration_secs, 3600 + 40 * 60 + 49, "要净计时 1:40:49");
}

/// 没有「项目」行时，靠标题里的 half marathon 兜底；
/// 途中点「5公里」照样要被排除。
#[test]
fn 没有项目行也能靠标题认出半马() {
    let r = rows(
        "MENGTAI HALF MARATHON 鄂尔多斯半程马拉松
净计时成绩： 01:40:49
5公里
10公里 00:46:58 00:23:42
15公里 01:11:38 00:24:40
20公里 01:35:43 00:24:05
2026年9月19日",
    );
    let c = extract(&r, "x.png", None, None).unwrap();
    assert!((c.km() - 21.0975).abs() < 1e-6, "{} km", c.km());
}

/// 真正的 5 公里比赛证书：没有分段表，那个「5公里」就是赛程本身。
#[test]
fn 五公里比赛不会被误伤() {
    let r = rows(
        "2026城市欢乐跑
项目：5公里
净计时成绩 00:25:10
2026年9月1日",
    );
    let c = extract(&r, "x.png", None, None).unwrap();
    assert!((c.km() - 5.0).abs() < 1e-6, "{} km", c.km());
}

#[test]
fn 缺日期时明确说缺什么() {
    let r = rows("完赛证书\n净计时成绩 3:52:10\n42.195公里");
    let err = extract(&r, "x.png", None, None).unwrap_err();
    assert!(format!("{err:#}").contains("日期"), "要说清缺什么：{err:#}");
}

#[test]
fn 真证书_榆林_填表版式也能取对姓名和号码() {
    // 2026 宝源·金澜榆林马拉松：标签在上、值在下，右栏分段表和标签并成一行。
    // 坑：①「参赛号码」那行混着「15KM 01:12:35」 ②「姓名」下面先是表头「分段点」
    // ③ 底部印章「2026榆林马拉松赛组委会」也含「马拉松赛」
    let r = rows(
        "2026宝源-金澜榆林马拉松
2026年9月26日
成绩证书
CERTIFICATE
姓名 分段成绩（净计时）
分段点 每5KM用时
乔鹏军 5KM 00:24:12 00:24:12
10KM 00:48:07 00:23:56
参赛号码 15KM 01:12:35 00:24:28
B11272 20KM 01:37:24 00:24:50
21.0975KM 01:42:43
比赛项目 25KM 02:02:15 00:24:50
马拉松 35KM 02:52:07 00:25:11
枪声成绩 40KM 03:18:18 00:26:12
终点 03:30:02
03:31:46
净计时成绩 枪声成绩 372 名 枪声成绩 404 名
03:30:02 净计时成绩 363 名 净计时成绩 395 名
2026檢林马拉松赛森会",
    );
    let c = extract(&r, "yulin.jpg", None, None).unwrap();
    assert_eq!(c.date, NaiveDate::from_ymd_opt(2026, 9, 26).unwrap());
    assert_eq!(c.duration_secs, 3 * 3600 + 30 * 60 + 2);
    assert!((c.km() - 42.195).abs() < 0.01);
    assert_eq!(c.bib.as_deref(), Some("B11272"), "别把分段表的 15KM 当号码");
    assert_eq!(
        c.name.as_deref(),
        Some("乔鹏军"),
        "别把表头「分段点」当姓名"
    );
    assert_eq!(c.race, "2026宝源-金澜榆林马拉松", "印章上的组委会不是标题");
}

#[test]
fn 同一天同距离重复识别只留一条() {
    let home = tempfile::tempdir().unwrap();
    let mut c = Certificate {
        race: "2026兰州马拉松".into(),
        date: NaiveDate::from_ymd_opt(2026, 9, 20).unwrap(),
        start_time: None,
        distance_m: 42195.0,
        duration_secs: 13930,
        bib: None,
        name: None,
        source: "a.png".into(),
        uploaded_at: None,
        activity_id: None,
    };
    upsert(home.path(), &c).unwrap();
    c.duration_secs = 13900;
    upsert(home.path(), &c).unwrap();
    let all = load_store(home.path());
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].duration_secs, 13900);
}

#[test]
fn 重复识别不会抹掉已写入的记号() {
    let home = tempfile::tempdir().unwrap();
    let mut c = Certificate {
        race: "2026度小满西安马拉松赛".into(),
        date: NaiveDate::from_ymd_opt(2026, 10, 18).unwrap(),
        start_time: NaiveTime::from_hms_opt(7, 30, 0),
        distance_m: 42195.0,
        duration_secs: 13504,
        bib: Some("C23928".into()),
        name: Some("乔鹏军".into()),
        source: "ximg.jpg".into(),
        uploaded_at: None,
        activity_id: None,
    };
    upsert(home.path(), &c).unwrap();
    mark_uploaded(home.path(), c.date, c.distance_m, Some("998877")).unwrap();

    // 再识别一次同一张证书：号码和起跑时间都没认出来，但「已写入」必须留着
    c.bib = None;
    c.start_time = None;
    c.duration_secs = 13509;
    upsert(home.path(), &c).unwrap();

    let all = load_store(home.path());
    assert_eq!(all.len(), 1);
    assert!(all[0].is_uploaded(), "已写入的记号不能被覆盖掉");
    assert_eq!(all[0].activity_id.as_deref(), Some("998877"));
    assert_eq!(all[0].bib.as_deref(), Some("C23928"), "旧号码要沿用");
    assert_eq!(
        all[0].start_time,
        NaiveTime::from_hms_opt(7, 30, 0),
        "上次补过的起跑时间不能被清空"
    );
    assert_eq!(all[0].duration_secs, 13509, "成绩要以新识别的为准");
}

#[test]
fn 同一场比赛的距离容差是五百米且不含边界() {
    let day = NaiveDate::from_ymd_opt(2026, 10, 18).unwrap();
    let other = NaiveDate::from_ymd_opt(2026, 10, 19).unwrap();

    // 同一天、距离差 1 米：同一场
    assert!(same_race(day, 42195.0, day, 42196.0));
    assert!(same_race(day, 42195.0, day, 42195.0), "完全一样当然算");
    // 差 499.9 米还算，正好 500 米不算——边界要卡在「不到」
    assert!(same_race(day, 42195.0, day, 42694.9), "差 499.9 米算同一场");
    assert!(!same_race(day, 42195.0, day, 42695.0), "正好差 500 米不算");

    // 差得远：不能因为日期一样就并成一场（`&&` 写成 `||` 会在这里暴露）。
    // 顺带卡住 `-` 写成 `/`：1000/5000 只有 0.2，比 500 小得多。
    assert!(!same_race(day, 1000.0, day, 5000.0), "距离差 4 公里是两场");
    // 日期不同、距离一样：也不能算同一场（同样暴露 `||`）
    assert!(!same_race(day, 42195.0, other, 42195.0), "差一天是两场");
}

#[test]
fn 记账只落在同一天同距离的那条上() {
    let home = tempfile::tempdir().unwrap();
    let day = NaiveDate::from_ymd_opt(2026, 10, 18).unwrap();
    let mut a = cert_for("西安马拉松", 18, false);
    a.distance_m = 42195.0;
    let mut b = cert_for("同一天的十公里", 18, false);
    b.distance_m = 10000.0;
    upsert(home.path(), &a).unwrap();
    upsert(home.path(), &b).unwrap();

    // 只给全马记账；十公里那条不能被顺手标成已上传
    mark_uploaded(home.path(), day, 42195.0, Some("123")).unwrap();
    let all = load_store(home.path());
    assert_eq!(all.len(), 2);
    let full = all.iter().find(|c| c.distance_m > 40000.0).unwrap();
    let ten = all.iter().find(|c| c.distance_m < 20000.0).unwrap();
    assert_eq!(full.activity_id.as_deref(), Some("123"));
    assert!(full.is_uploaded());
    assert!(
        !ten.is_uploaded(),
        "十公里那条不该被标成已写入：{}",
        ten.summary()
    );

    // 差 500 米以上的距离匹配不上，什么都不写
    mark_uploaded(home.path(), day, 50000.0, Some("999")).unwrap();
    let all = load_store(home.path());
    assert!(
        all.iter().all(|c| c.activity_id.as_deref() != Some("999")),
        "对不上任何一条时不许乱写"
    );
}

#[test]
fn 记账对不上任何一条时不动文件() {
    let home = tempfile::tempdir().unwrap();
    // 账本还不存在：记一笔「写过了」，不该顺手造出一个空账本
    mark_uploaded(
        home.path(),
        NaiveDate::from_ymd_opt(2026, 10, 18).unwrap(),
        42195.0,
        Some("1"),
    )
    .unwrap();
    assert!(
        !store_path(home.path()).exists(),
        "没有对应记录就不该创建账本文件"
    );

    // 有账本但日期对不上：文件内容一个字节都不许变
    upsert(home.path(), &cert_for("兰州马拉松", 20, false)).unwrap();
    let before = std::fs::read_to_string(store_path(home.path())).unwrap();
    mark_uploaded(
        home.path(),
        NaiveDate::from_ymd_opt(2026, 10, 21).unwrap(),
        42195.0,
        Some("2"),
    )
    .unwrap();
    let after = std::fs::read_to_string(store_path(home.path())).unwrap();
    assert_eq!(before, after, "没匹配上就不该重写账本");
}

fn cert_for(race: &str, day: u32, uploaded: bool) -> Certificate {
    Certificate {
        race: race.into(),
        date: NaiveDate::from_ymd_opt(2026, 10, day).unwrap(),
        start_time: NaiveTime::from_hms_opt(7, 30, 0),
        distance_m: 42195.0,
        duration_secs: 13504,
        bib: None,
        name: None,
        source: "a.png".into(),
        uploaded_at: uploaded.then(|| "2026-11-18 12:00".to_string()),
        activity_id: uploaded.then(|| "1".to_string()),
    }
}

/// 回归（变异测试抓出来的，数据安全级）：同一天 + 距离相近，两个条件必须同时成立。
///
/// 把 `&&` 改成 `||`，判据就变成「同一天就算同一场」或者「距离一样就算同一场」。
/// 榆林和西马都是全马、距离只差几百米、日期不同——一旦按 `||` 判，
/// 两场会被并成一条，账号里少一场马拉松，而且几个月都发现不了。
#[test]
fn same_race_needs_both_same_day_and_close_distance() {
    let a = cert_for("榆林马拉松", 26, false);

    // 同一天，但一个全马一个半马
    let same_day_far = Certificate {
        distance_m: 21100.0,
        ..cert_for("半程马拉松", 26, false)
    };
    // 距离一样，但差了一周
    let other_day_close = cert_for("西安马拉松", 18, false);

    assert!(a.is_same_race(&a.clone()), "自己当然算同一场");
    assert!(
        !a.is_same_race(&same_day_far),
        "同一天但距离差一半，不能算同一场"
    );
    assert!(
        !a.is_same_race(&other_day_close),
        "距离一样但不同天，不能算同一场"
    );
}

/// 回归：500 米是「同一场」的硬边界，差正好 500 米要算两场。
#[test]
fn exactly_five_hundred_meters_apart_is_a_different_race() {
    let a = cert_for("榆林马拉松", 26, false);
    let b = Certificate {
        distance_m: 42195.0 + 500.0,
        ..cert_for("榆林马拉松", 26, false)
    };
    assert!(!a.is_same_race(&b), "差正好 500 米，按两场算");
}

/// 回归：summary 是屏幕上唯一一行给用户看的摘要，不能是空串。
///
/// 距离要写出 42.195，不是 42.20——马拉松就是 42.195 公里，舍成两位
/// 看着像多记了 5 米，用户会以为工具把距离算错了。
#[test]
fn summary_shows_date_time_race_distance_and_duration() {
    let s = cert_for("榆林马拉松", 26, false).summary();
    for want in ["2026-10-26", "07:30", "榆林马拉松", "42.195 km", "3:45:04"] {
        assert!(s.contains(want), "摘要里少了「{want}」：{s}");
    }
    assert!(!s.contains("42.20 km"), "别再舍成 42.20：{s}");
}

/// 填表指引只该点名「还没进去」的那几场，已经写进去的别再让人填一遍。
#[test]
fn 填表指引只列还没进账号的比赛() {
    let guide = render_fill_guide(&[
        cert_for("榆林马拉松", 18, false),
        cert_for("西安马拉松", 19, true),
    ]);

    assert!(guide.contains("榆林马拉松"), "要列出待填的那场：\n{guide}");
    assert!(
        !guide.contains("西安马拉松"),
        "已经写进账号的不该再让人填：\n{guide}"
    );
    assert!(
        guide.contains("所有活动"),
        "要写全入口路径（只写「右上 +」会在首页找不到按钮）：\n{guide}"
    );
    assert!(
        guide.contains("App 里没有入口"),
        "用户实测 App 里找不到，必须提前说明，别让人白翻：\n{guide}"
    );
    assert!(guide.contains("3:45:04"), "要给出能照着抄的时长：\n{guide}");
    assert!(guide.contains("07:30"), "要给出起跑时间：\n{guide}");
}

/// 全写进去了就别再啰嗦，调用方据此不打印。
#[test]
fn 全部写进去就不打印填表指引() {
    let guide = render_fill_guide(&[cert_for("榆林马拉松", 18, true)]);
    assert!(guide.is_empty(), "没有待填的就不该有提示：\n{guide}");
}

#[test]
fn 清单里已写入的那场会打勾() {
    let home = tempfile::tempdir().unwrap();
    let c = Certificate {
        race: "2026宝源-金澜榆林马拉松".into(),
        date: NaiveDate::from_ymd_opt(2026, 9, 26).unwrap(),
        start_time: None,
        distance_m: 42195.0,
        duration_secs: 12602,
        bib: Some("B11272".into()),
        name: None,
        source: "yulin.jpg".into(),
        uploaded_at: None,
        activity_id: None,
    };
    upsert(home.path(), &c).unwrap();
    let before = render_checklist(&load_store(home.path()));
    assert!(before.contains("☐"), "还没上传应该是空勾：\n{before}");

    mark_uploaded(home.path(), c.date, c.distance_m, Some("123456")).unwrap();
    let after = render_checklist(&load_store(home.path()));
    assert!(
        after.contains("✔ 已写入 #123456"),
        "上传后要打勾：\n{after}"
    );
    assert!(!after.contains("☐"), "不该还有空勾：\n{after}");
}
/// 回归：填表指引里的「开始」，必须和真正上传时用的默认值一致。
///
/// 之前指引写死 07:30、上传按 08:00，同一场比赛屏幕上和账号里能对不上。
/// 这种不一致用户查不出来，只会觉得「怎么跟我填的不一样」。
#[test]
fn 没印起跑时刻时用统一默认值并标出来() {
    let mut c = cert_for("榆林马拉松", 18, false);
    c.start_time = None;
    let guide = render_fill_guide(&[c]);

    let expect = crate::util::default_start_time()
        .format("%H:%M")
        .to_string();
    assert!(
        guide.contains(&expect),
        "要用项目统一的默认值 {expect}：\n{guide}"
    );
    assert!(
        guide.contains("按默认"),
        "要说明这个时间不是从成绩单认出来的：\n{guide}"
    );
}

/// 横排三列的证书，OCR 会把「参赛号码：」「比赛项目：马拉松」「枪声成绩：
/// 04:03:13」粘成一行。那行含「马拉松」又够长，原本得分最高，会被当成赛事名
/// 写进 Connect。名字错了比没认出来更难发现——宁可用占位名让人来补。
#[test]
fn 三列标签粘成一行时不算赛事名() {
    let rows = vec![
        "参赛号码：比赛项目：马拉松枪声成绩：04:03:13".to_string(),
        "2026年6月21日".to_string(),
        "42.195公里".to_string(),
        "净计时成绩 04:00:44".to_string(),
    ];
    let c = extract(&rows, "jyg.jpg", None, None).unwrap();
    assert_eq!(c.race, "马拉松", "标签串不能当名字，宁可给占位：{}", c.race);
    assert!(!c.race.contains('：'), "名字里不该有冒号：{}", c.race);
}

/// 正常的赛事名只有一个冒号都没有，不能被上面的规则误伤。
#[test]
fn 正常赛事名不会被冒号规则排除() {
    let rows = vec![
        "2026度小满西安马拉松赛".to_string(),
        "2026年10月18日".to_string(),
        "42.195公里".to_string(),
        "净计时成绩 03:45:04".to_string(),
    ];
    let c = extract(&rows, "xian.jpg", None, None).unwrap();
    assert_eq!(c.race, "2026度小满西安马拉松赛");
}

/// 名字里已经带了年份，就别再拼一遍——不然会变成「20262026西安马拉松」。
#[test]
fn 名字里已有年份时不再重复拼() {
    let rows = vec![
        "2026西安马拉松赛".to_string(),
        "2026年10月18日".to_string(),
        "42.195公里".to_string(),
        "净计时成绩 03:45:04".to_string(),
    ];
    let c = extract(&rows, "xian.jpg", None, None).unwrap();
    assert_eq!(c.race, "2026西安马拉松赛", "年份被拼了两遍：{}", c.race);
    assert_eq!(c.race.matches("2026").count(), 1, "{}", c.race);
}

/// 一长一短两个候选时选长的（「度小满西安马拉松赛」比「西安马拉松赛」完整）。
#[test]
fn 赛事名选更完整的那条() {
    let rows = vec![
        "西安马拉松赛".to_string(),
        "2026度小满西安马拉松赛".to_string(),
        "2026年10月18日".to_string(),
        "42.195公里".to_string(),
        "净计时成绩 03:45:04".to_string(),
    ];
    let c = extract(&rows, "xian.jpg", None, None).unwrap();
    assert_eq!(c.race, "2026度小满西安马拉松赛", "该选更完整的：{}", c.race);
}

/// 赛会名和成绩栏挨得近时会被并成一行：「枪声成绩：03:46:39 2026兰州新区马拉松」。
/// 上一版把时间里的两个半角冒号也数进「标签行」判据，这一行被判成几列粘连、
/// 直接排除，名字只好落到印章的「组委会…海亮」上。名字错比认不出更危险。
#[test]
fn 成绩栏和赛会名并成一行时取后半截() {
    let rows = vec![
        "枪声成绩：03:46:39 2026兰州新区马拉松".to_string(),
        "兰州新区马拉松组發会 界G9｜回界M②賀阳学校HAILIANG海亮".to_string(),
        "2026.08.30".to_string(),
        "42.195公里".to_string(),
        "净成绩：03:43:01".to_string(),
    ];
    let c = extract(&rows, "lzxq.jpg", None, None).unwrap();
    assert_eq!(c.race, "2026兰州新区马拉松", "名字里混进了标签：{}", c.race);
    assert!(!c.race.contains(':'), "时间不该进名字：{}", c.race);
}

/// 时间戳不能混进赛事名（clean_tokens 的过滤）。
#[test]
fn 时间戳不会被当成赛事名的一部分() {
    let rows = vec![
        "2026兰州新区马拉松".to_string(),
        "枪声成绩：03:46:39".to_string(),
        "2026.08.30".to_string(),
        "42.195公里".to_string(),
        "净成绩：03:43:01".to_string(),
    ];
    let c = extract(&rows, "lzxq.jpg", None, None).unwrap();
    assert_eq!(c.race, "2026兰州新区马拉松");
}

/// 年份单独占一行时才该拼；名字里已经有了就别再拼一次。
/// 这条用独立的「2026」行——只写在「2026年10月18日」里，find_year 认不出来。
#[test]
fn 独立的年份行只拼一次() {
    let rows = vec![
        "2026".to_string(),
        "2026西安马拉松赛".to_string(),
        "2026年10月18日".to_string(),
        "42.195公里".to_string(),
        "净计时成绩 03:45:04".to_string(),
    ];
    let c = extract(&rows, "xian.jpg", None, None).unwrap();
    assert_eq!(c.race, "2026西安马拉松赛", "年份拼了两遍：{}", c.race);
}

/// 时间戳混在名字前面（没带全角冒号，所以不会被 rsplit 截掉）时，
/// clean_tokens 必须把它丢掉，不能并进赛事名。
#[test]
fn 时间戳即使不带标签也要丢掉() {
    let rows = vec![
        "03:46:39 2026兰州新区马拉松".to_string(),
        "2026.08.30".to_string(),
        "42.195公里".to_string(),
        "净计时成绩 03:43:01".to_string(),
    ];
    let c = extract(&rows, "lzxq.jpg", None, None).unwrap();
    assert_eq!(c.race, "2026兰州新区马拉松", "时间混进名字：{}", c.race);
}

// ---------------------------------------------------------------- 字段判据的边界
//
// 上面几条是「整张证书」的端到端断言，下面这些是「一行字 → 一个字段」的判据。
// 单看每个函数都很小，但判据被改坏时用户拿到的是**错的东西**，不是报错：
//   速度行认不出 → 距离读成 11 公里（西马那次就是这个）
//   分段行认不出 → 全马读成 5 公里（鄂尔多斯那次）
//   成绩合法区间判错 → 账户里写下 4:00:00 这种假成绩
// 变异测试在这组函数上漏了 69 个，绝大多数是「关键词列表里的 || 改成 &&」——
// 只测一个关键词发现不了，得逐个写法都点一遍。

#[test]
fn 速度行的每种写法都要认出来() {
    // 认不出任何一条，pick_distance 就会把那行的数字当成比赛距离。
    // 每条只带**一个**关键词：带上「时速」「配速」这种通用词，别的关键词
    // 被改坏了也会被它救回来，测试就白测了（上一轮就是这么漏掉的）。
    for line in [
        "11.24km/h",
        "11.24km／h", // 全角斜杠，OCR 常见
        "00:05:21/km",
        "00:05:21／km",
        "配速 5'30\"",
        "时速 11.2",
        "Speed 11.24",
        "PACE 5:21",
    ] {
        assert!(
            is_speed_or_pace(line),
            "这行是速度/配速，不能被当成距离：{line}"
        );
    }
    // 反例：写了 km 但不是速度行
    assert!(!is_speed_or_pace("42.195公里"));
    assert!(!is_speed_or_pace("全程马拉松"));
}

#[test]
fn 分段行的每种写法都要认出来() {
    for line in [
        "分段成绩（净计时）",
        "SPLIT 5km",
        "终点 FINISH",
        "finish 03:45:04",
    ] {
        assert!(is_split_row(line), "这行是分段表，不能当赛程：{line}");
    }
    assert!(!is_split_row("42.195公里"));
}

#[test]
fn 全程半程的每种写法都要认出来() {
    for line in ["全程", "全马", "full marathon"] {
        assert!(is_full(line), "{line} 是全程");
    }
    for line in ["半程", "半马", "half marathon"] {
        assert!(is_half(line), "{line} 是半程");
    }
    assert!(!is_full("半程"), "半程里也有「程」字");
    assert!(!is_half("全程"));
}

#[test]
fn 人名要挡掉表格抬头和长度不对的串() {
    for good in ["乔鹏军", "张百忍", "李雷", "QIAO", "PENGJUN"] {
        assert!(is_person_name(good), "{good} 是人名");
    }
    for bad in [
        "分段", "成绩", "排名", "项目", "号码", "终点", "起点", "用时", "时间", "姓名", "选手",
        "计时",
    ] {
        assert!(!is_person_name(bad), "{bad} 是表格抬头，不是人名");
    }
    assert!(!is_person_name("乔"), "一个汉字太短，多半是切出来的");
    assert!(!is_person_name("欧阳娜娜娜娜娜"), "七个汉字太长");
    assert!(!is_person_name("a"), "单字母不是名字");
    assert!(!is_person_name("乔1"), "汉字里夹数字是 OCR 乱码");
    assert!(
        !is_person_name("1234567890123456789012345"),
        "纯数字再长也不是名字"
    );
}

#[test]
fn 成绩要拒绝不可能的分秒() {
    assert_eq!(
        find_hms("净计时成绩 03:45:04"),
        Some(3 * 3600 + 45 * 60 + 4)
    );
    // 03:60:00 是 OCR 把 03:00:00 认错了。当作 4 小时写进账户，比没认出来更坏。
    assert_eq!(find_hms("03:60:00"), None, "60 分钟要拒绝");
    assert_eq!(find_hms("03:45:60"), None, "60 秒要拒绝");
    assert_eq!(find_hms("30:00:00"), None, "30 小时不是路跑成绩");
    assert_eq!(find_hms("03:45"), None, "两段是时刻不是成绩");
    assert_eq!(find_hms("3.45.04"), None, "点分隔不是 FIT 的时分秒");
}

#[test]
fn 起跑时刻只认零到二十三点() {
    assert_eq!(find_clock("起跑 07:30"), NaiveTime::from_hms_opt(7, 30, 0));
    assert_eq!(find_clock("24:00"), None, "没有 24 点");
    assert_eq!(find_clock("07:60"), None, "没有 60 分");
    assert_eq!(find_clock("123:45"), None, "三位小时不是时刻");
    assert_eq!(find_clock("03:45:04"), None, "三段是成绩不是时刻");
}

#[test]
fn 三行带时间才算分段表() {
    let two = rows("05km 00:24:38\n10km 00:49:17");
    assert!(!has_split_table(&two), "两行可能只是起终点，不算分段表");

    let three = rows("05km 00:24:38\n10km 00:49:17\n终点 03:45:04");
    assert!(has_split_table(&three), "正好三行就是分段表");

    let four = rows("05km 00:24:38\n10km 00:49:17\n15km 01:14:41\n终点 03:45:04");
    assert!(has_split_table(&four), "四行更该算分段表");
}

#[test]
fn 光秃秃的标准公里数才是分段点() {
    for line in ["5公里", "10km", "15.0公里", "20 千米"] {
        assert!(is_bare_round_distance(line), "{line} 是标准分段点");
    }
    assert!(!is_bare_round_distance("42公里"), "42 不在标准分段点里");
    assert!(!is_bare_round_distance("5.5公里"), "5.5 不是标准点");
    assert!(
        !is_bare_round_distance("42.195公里"),
        "带小数的全马距离不是分段点"
    );
}

#[test]
fn 赛事名打分_公章和乱码要垫底() {
    // 「××马拉松赛」最像正名；结尾就是名字本身再加 5；9 个字给 9-6=3。
    assert_eq!(race_score("度小满西安马拉松赛"), 18, "10 + 5 + (9-6)");
    // 印章上的组委会不是标题
    assert!(
        race_score("西安马拉松赛组委会") < race_score("西安马拉松赛"),
        "公章要扣分"
    );
    // OCR 把 logo 认成「田110合」这种汉字夹数字的串：10 + 0 - 20 + (12-6) = -4。
    // 写死分数而不是只比大小——「扣 20 分」改成「除以 20」时，比大小照样成立
    // （16/20=0 仍然小于 18），只有断言具体值才抓得住。
    assert_eq!(race_score("西安马拉松赛 田110合"), -4, "乱码扣 20 分");
}

#[test]
fn 公章行不当赛事名() {
    // 写进 Connect 的名字错了比没认出来更难发现——没认出来至少有兜底。
    let only_seal = rows("西安马拉松赛组委会");
    assert!(
        pick_race(&only_seal).is_none(),
        "公章不是赛事名，宁可用兜底的「马拉松」"
    );

    let both = rows("西安马拉松赛组委会\n度小满西安马拉松赛");
    assert_eq!(
        pick_race(&both).as_deref(),
        Some("度小满西安马拉松赛"),
        "有正名时要挑正名"
    );
}

#[test]
fn 项目描述和证书抬头都不算赛事名() {
    // 每行只触发**一条**排除规则：同时踩中「男子」「全程」「公里」的话，
    // 改坏其中一条，另外两条会把它救回来。
    for line in [
        "男子马拉松",                  // 开头是性别
        "女子马拉松",                  // 同上
        "全程马拉松",                  // 开头是全程
        "半程马拉松",                  // 开头是半程
        "项目 马拉松",                 // 开头是「项目」
        "马拉松完赛证书",              // 含「证书」
        "马拉松 MARATHON CERTIFICATE", // 含 certificate
        "马拉松 42.195公里",           // 含「公里」
        "马拉松 42.195km",             // 含 km
    ] {
        let only = rows(line);
        assert!(pick_race(&only).is_none(), "这行不是赛事名：{line}");
    }

    // 横排三列的证书会被 OCR 粘成一行，两个全角冒号说明这是「标签：值」拼起来的
    let glued = rows("参赛号码：C23928 比赛项目：马拉松");
    assert!(pick_race(&glued).is_none(), "拼起来的几列不是赛事名");
}

#[test]
fn 乱码判别只看汉字夹数字() {
    assert!(looks_garbled("田110合"));
    assert!(!looks_garbled("2026兰州马拉松"), "年份在开头是正常写法");
    assert!(!looks_garbled("a1b"), "纯英文夹数字不是中文乱码");
}

#[test]
fn 清理赛事名时丢掉数字时间戳和符号() {
    assert_eq!(clean_tokens("西安 2026 马拉松赛"), "西安马拉松赛");
    assert_eq!(clean_tokens("西安 03:46:39 马拉松赛"), "西安马拉松赛");
    assert_eq!(clean_tokens("| • 西安马拉松赛 —"), "西安马拉松赛");
    assert_eq!(clean_tokens("2026 兰州 马拉松"), "兰州马拉松");
}

#[test]
fn 带日期的成绩行不能被当成日期跳过() {
    // 「2026年10月25日 净计时成绩 03:45:04」一行里既有日期又有成绩。
    // pick_duration 要排除的是「只有日期」的行，不是「日期和成绩挨在一起」的行。
    // 判断写成 `||` 或漏掉 `!`，整行会被跳过，成绩就没了。
    let r = rows("2026年10月25日 净计时成绩 03:45:04");
    assert_eq!(
        pick_duration(&r),
        Some(3 * 3600 + 45 * 60 + 4),
        "日期和成绩在同一行也要取到成绩"
    );
}

#[test]
fn 项目行说的距离优先于旁边的零散公里数() {
    // 有些证书不写「42.195 公里」，只在项目栏写「全程马拉松」。
    // 「项目」那一行是最可靠的来源：旁边可能还印着段落字样「5公里」。
    // 这行一旦被跳过，距离就退化成那个 5 公里——全马写成 5 公里。
    let r = rows("项目：全程马拉松\n5公里\n净计时成绩 03:45:04\n2026年10月25日");
    assert!(
        (pick_distance(&r).unwrap_or(0.0) - 42_195.0).abs() < 1.0,
        "项目栏写的全程才是赛程：{:?}",
        pick_distance(&r)
    );

    // 10 公里比赛只写组别也要读得出来。
    let ten = rows("项目：10公里组\n净计时成绩 00:50:00\n2026年9月19日");
    assert!(
        (pick_distance(&ten).unwrap_or(0.0) - 10_000.0).abs() < 1.0,
        "项目栏里的 10 公里就是赛程：{:?}",
        pick_distance(&ten)
    );
}

#[test]
fn 空行不算进分段表的行数() {
    // has_split_table 数的是「带时间的行」，不是「总行数」。
    // 空行、标题行都不能凑数，否则两行分段就会被当成完整分段表。
    let with_blank = vec![
        "分段成绩".to_string(),
        "05km 00:24:38".to_string(),
        "10km 00:49:17".to_string(),
        String::new(),
    ];
    assert!(!has_split_table(&with_blank), "只有两行带时间，空行不算");
}

#[test]
fn 时间被括号包住也要数得出来() {
    // 证书上常写「净计时（03:45:04）」。修剪时只该削掉数字和冒号以外的东西。
    assert_eq!(count_clocks("净计时（00:24:38）"), 1);
    assert_eq!(count_clocks("00:24:38"), 1);
    // 不是时间的冒号串不算
    assert_eq!(count_clocks("ab:cd:ef"), 0, "字母不是时分秒");
}

#[test]
fn 起跑时刻被括号包住也要认() {
    assert_eq!(
        find_clock("起跑时间（07:30）"),
        NaiveTime::from_hms_opt(7, 30, 0),
        "全角括号要削掉"
    );
}

#[test]
fn 清理赛事名时逐类丢掉没用的词() {
    // 每一类单独一条：带在一起测的话，某条判据坏了会被别的救回来。
    assert_eq!(clean_tokens("田110合"), "", "乱码整块丢掉");
    assert_eq!(clean_tokens("2026"), "", "纯数字丢掉");
    assert_eq!(clean_tokens("03:46:39"), "", "时间戳丢掉");
    assert_eq!(clean_tokens("••"), "", "纯符号丢掉");
    assert_eq!(clean_tokens("西安 马拉松"), "西安马拉松", "中文直接连起来");
}

#[test]
fn 有分段表时非标准距离仍然要读出来() {
    // 分段表里是 5/10/15 公里这些标准点，比赛本身可能写「42公里」这种非标准
    // 距离（越野、超马常见，不一定是 42.195）。有分段表不等于「所有距离行都
    // 作废」——只有「带时间」或「正好是标准分段点」的行才该跳过。
    // 判断写成 `||` 就等于「有表就全跳过」，距离彻底没了。
    let r = rows(
        "2026 山地越野赛
05公里 00:24:38
10公里 00:49:17
15公里 01:14:41
42公里
净计时成绩 03:45:04
2026年5月1日",
    );
    assert!(
        (pick_distance(&r).unwrap_or(0.0) - 42_000.0).abs() < 1.0,
        "分段表旁边的 42 公里就是赛程：{:?}",
        pick_distance(&r)
    );
}

/// 识别那一步的两头：解析输出的格式、以及调外部程序失败时说的话。
/// 这里从头到尾没有碰真的 Vision 框架——用缓存目录里放个假程序代替。
mod ocr {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    /// 往缓存目录里塞一个假识别程序，内容就是这里的 shell 脚本。
    fn fake_bin(home: &Path, script: &str) {
        let bin = ocr_bin_path(home);
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn 识别结果按制表符拆成纵坐标横坐标和文字() {
        let out = "0.845\t0.302\t2026度小满西安马拉松赛\n\
                   0.700\t0.310\t净计时成绩 3:52:10\n";
        let lines = parse_ocr_output(out);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].y, 0.845);
        assert_eq!(lines[0].x, 0.302);
        assert_eq!(lines[0].text, "2026度小满西安马拉松赛");
        assert_eq!(lines[1].text, "净计时成绩 3:52:10");
    }

    #[test]
    fn 文字里本身带制表符时不许被切碎() {
        // 只切前两个制表符，第三段整段都是文字（识别结果偶尔带内部空白）
        let lines = parse_ocr_output("0.5\t0.5\t甲\t乙\n");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "甲\t乙", "三段之后的内容要原样保留");
    }

    #[test]
    fn 认不出的行和空文字都跳过而不是报错() {
        // 少一列、坐标不是数字、文字只有空白：这三种都不算一行有效结果。
        // 图片上总有页码之类的噪声，为它们中断整次识别没有意义。
        let out = "\
                   0.1\t0.2\n\
                   abc\t0.2\t只有坐标错\n\
                   0.1\t0.2\t   \n\
                   \n\
                   0.1\t0.2\t真正的字\n";
        let lines = parse_ocr_output(out);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert_eq!(lines[0].text, "真正的字");
        assert!(parse_ocr_output("").is_empty());
    }

    #[test]
    fn 缓存里已经有程序就跑它不再编译() {
        let home = tempfile::tempdir().unwrap();
        // 假程序：不理睬传进来的图片，直接吐两行（第二行文字为空）
        fake_bin(
            home.path(),
            "#!/bin/sh\nprintf '0.4\\t0.2\\t一路奔跑\\n0.3\\t0.1\\t\\n'\n",
        );
        let img = home.path().join("cert.png");
        std::fs::write(&img, b"not really a png").unwrap();

        let lines = ocr_image(home.path(), &img).unwrap();
        assert_eq!(lines.len(), 1, "空文字那行要被滤掉：{lines:?}");
        assert_eq!(lines[0].text, "一路奔跑");
        assert_eq!(lines[0].y, 0.4);
    }

    #[test]
    fn 识别程序失败时把它的原话带出来() {
        let home = tempfile::tempdir().unwrap();
        fake_bin(home.path(), "#!/bin/sh\necho '图太小' >&2\nexit 3\n");
        let img = home.path().join("cert.png");
        std::fs::write(&img, b"x").unwrap();

        let err = ocr_image(home.path(), &img).unwrap_err().to_string();
        assert!(err.contains("这张图没读出来"), "{err}");
        assert!(err.contains("图太小"), "要带识别程序说的原因：{err}");
        assert!(!err.contains("exit"), "别把退出码当解释：{err}");
    }

    #[test]
    fn 外部程序什么都不说时也要留一句话() {
        let home = tempfile::tempdir().unwrap();
        fake_bin(home.path(), "#!/bin/sh\nexit 1\n");
        let img = home.path().join("cert.png");
        std::fs::write(&img, b"x").unwrap();

        let err = ocr_image(home.path(), &img).unwrap_err().to_string();
        assert!(err.contains("没有错误输出"), "不能只留一个冒号：{err}");
    }

    #[test]
    fn 缓存的名字带版本号() {
        // 改了识别程序就加一，旧缓存自然失效——所以文件名里必须有这个号
        let home = Path::new("/home/me/.ferry");
        assert_eq!(ocr_bin_path(home), home.join("cache").join("ocr-v2"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn 缓存里没有就调编译器编出来() {
        let home = tempfile::tempdir().unwrap();
        let cc = home.path().join("fake-swiftc");
        // 假编译器：照着「-o 输出 源码」的约定产出一个能跑的程序，
        // 顺便验证源码真的被写到了它收到的那个路径上。
        std::fs::write(
            &cc,
            r#"#!/bin/sh
src=""
out=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) shift; out="$1" ;;
    *) src="$1" ;;
  esac
  shift
done
if [ ! -s "$src" ]; then echo "源码是空的: $src" >&2; exit 4; fi
printf '#!/bin/sh\nprintf "0.9\\t0.1\\t编出来的\\n"\n' > "$out"
chmod +x "$out"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();

        let bin = ensure_ocr_bin_with(home.path(), cc.to_str().unwrap()).unwrap();
        assert_eq!(bin, ocr_bin_path(home.path()));
        assert!(bin.exists(), "编译完得真有这个文件");

        // 编出来的东西能跑：整条路走一遍
        let img = home.path().join("cert.png");
        std::fs::write(&img, b"x").unwrap();
        let lines = ocr_image(home.path(), &img).unwrap();
        assert_eq!(lines[0].text, "编出来的");
    }

    #[test]
    fn 编译器起不来时告诉你去装命令行工具() {
        let home = tempfile::tempdir().unwrap();
        let err = ensure_ocr_bin_with(home.path(), "/nonexistent/swiftc")
            .unwrap_err()
            .to_string();
        assert!(err.contains("xcode-select --install"), "{err}");
        assert!(
            err.contains("ferry run manual"),
            "得给一条现在就能走的路：{err}"
        );
    }

    #[test]
    fn 编译器自己失败时要说清是编译失败而不是没装() {
        let home = tempfile::tempdir().unwrap();
        let cc = home.path().join("bad-swiftc");
        std::fs::write(
            &cc,
            "#!/bin/sh\necho 'error: cannot find type Line' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();

        let err = ensure_ocr_bin_with(home.path(), cc.to_str().unwrap())
            .unwrap_err()
            .to_string();
        assert!(err.contains("编译识别程序失败"), "{err}");
        assert!(
            err.contains("cannot find type Line"),
            "要带编译器的原话：{err}"
        );
        assert!(
            !err.contains("xcode-select"),
            "装了才编不过，再让人去装一遍没用：{err}"
        );
    }

    #[test]
    fn 编译器静默失败时也留一句话() {
        let home = tempfile::tempdir().unwrap();
        let cc = home.path().join("quiet-swiftc");
        std::fs::write(&cc, "#!/bin/sh\nexit 9\n").unwrap();
        std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).unwrap();

        let err = ensure_ocr_bin_with(home.path(), cc.to_str().unwrap())
            .unwrap_err()
            .to_string();
        assert!(err.contains("编译识别程序失败"), "{err}");
        assert!(err.contains("没有错误输出"), "{err}");
    }

    #[test]
    fn 起不来和退出码非零是两种原因() {
        // 一个是没装/路径不对，一个是装了但编不过——用户要做的事完全不同
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert!(spawn_failure(&missing).contains("xcode-select"));
        let denied = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(!spawn_failure(&denied).contains("xcode-select"));
        assert!(spawn_failure(&denied).contains("编译识别程序失败"));
    }
}

#[test]
fn 清单末尾那句按写进去几场来写() {
    // 一场都没写：不提这件事，免得让人以为漏了什么
    assert_eq!(uploaded_summary(0, 3), None);
    assert_eq!(uploaded_summary(0, 0), None);

    let part = uploaded_summary(1, 3).unwrap();
    assert!(part.contains("其中 1 场"), "{part}");
    assert!(part.contains("剩下的"), "没写完才叫人继续填：{part}");

    // 全写完了就不该再说「剩下的照着上面填」——已经没剩下什么了
    let all = uploaded_summary(3, 3).unwrap();
    assert!(all.contains("这 3 场都已经写进"), "{all}");
    assert!(!all.contains("剩下的"), "全写完了还叫人填是自相矛盾：{all}");
}

#[test]
fn 一场都没写进时不提已写入() {
    let certs = vec![
        cert_for("兰州马拉松", 20, false),
        cert_for("榆林马拉松", 26, false),
    ];
    let text = render_checklist(&certs);
    assert!(text.contains("兰州马拉松"), "清单本身要有内容：{text}");
    assert!(
        !text.contains("已经写进 Connect"),
        "没有一场写进去，别提：{text}"
    );
    assert!(!text.contains("都已经写进"), "{text}");
}

#[test]
fn 全部写完之后清单说的是都完事了() {
    let certs = vec![
        cert_for("兰州马拉松", 20, true),
        cert_for("榆林马拉松", 26, true),
    ];
    let text = render_checklist(&certs);
    assert!(text.contains("这 2 场都已经写进"), "{text}");
    assert!(!text.contains("剩下"), "都写完了不该还有「剩下」：{text}");
    // 对账那一节每条都要带上写入时间：表格里只有编号，时间只在这儿
    assert_eq!(text.matches("｜已写入 #").count(), 2, "{text}");
    assert_eq!(text.matches("（2026-11-18").count(), 2, "{text}");
}
