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
