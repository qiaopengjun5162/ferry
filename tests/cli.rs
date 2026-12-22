//! 端到端：跑真正的 `ferry` 二进制，看它跟用户说的话对不对。
//!
//! 单元测试测的是函数；这里测的是「用户丢个东西进来，屏幕上会出现什么」。
//! 之前所有测试都在源码里，没有任何一条覆盖这个层面——而这正是用户唯一看得见的部分。
//!
//! 每条测试都在自己的临时 HOME 里跑，不会碰真实的 `~/.ferry`。

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// 一个隔离的 HOME + 工作目录，用完自动删。
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "ferry-cli-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        Self { root }
    }

    fn home(&self) -> PathBuf {
        self.root.join("home")
    }

    fn dir(&self, name: &str) -> PathBuf {
        let d = self.root.join(name);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn file(&self, name: &str, body: &[u8]) -> PathBuf {
        let p = self.root.join(name);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&p, body).unwrap();
        p
    }

    /// 跑 ferry，参数照给，HOME 指向沙盒。
    fn ferry(&self, args: &[&Path]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ferry"));
        cmd.env("HOME", self.home());
        cmd.args(args);
        cmd.output().expect("ferry 跑不起来")
    }

    fn ferry_args(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ferry"));
        cmd.env("HOME", self.home());
        cmd.args(args);
        cmd.output().expect("ferry 跑不起来")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn text(o: &Output) -> String {
    let mut s = String::from_utf8_lossy(&o.stdout).to_string();
    s.push_str(&String::from_utf8_lossy(&o.stderr));
    s
}

const GPX: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1">
 <trk><name>晨跑</name><type>running</type><trkseg>
  <trkpt lat="34.20" lon="108.90"><ele>400</ele><time>2026-09-01T07:00:00Z</time></trkpt>
  <trkpt lat="34.201" lon="108.901"><ele>401</ele><time>2026-09-01T07:05:00Z</time></trkpt>
  <trkpt lat="34.202" lon="108.902"><ele>402</ele><time>2026-09-01T07:10:01Z</time></trkpt>
 </trkseg></trk>
</gpx>
"#;

#[test]
fn bare_run_prints_the_usages() {
    let s = Sandbox::new("bare");
    let o = s.ferry_args(&[]);
    let t = text(&o);
    assert!(o.status.success(), "裸跑应该正常退出：{t}");
    assert!(
        t.contains("ferry 歌.mp3"),
        "首屏要给人能直接照抄的用法：{t}"
    );
    assert!(
        t.contains("把东西送进佳明，把数据算回本地"),
        "首屏先讲清它做什么：{t}"
    );
    assert!(
        t.contains("ferry plan.json") && t.contains("ferry run brief run.gpx"),
        "训练课表和跑后数据也要在首屏能照抄：{t}"
    );
}

/// 回归：帮助里不能再冒出已删除的命令。
/// 这不是洁癖——用户会照着帮助敲，敲了就报错。
#[test]
fn help_does_not_mention_removed_commands() {
    let s = Sandbox::new("help");
    let t = text(&s.ferry_args(&["--help"]));
    for gone in ["scan", "playlist", "verify", "clean", "tui"] {
        assert!(
            !t.to_lowercase().contains(&format!("ferry {gone}")),
            "帮助里还留着已删除的命令 `{gone}`：{t}"
        );
    }
}

/// 回归：路径打错 ≠ 文件夹是空的。
/// 这两件事用户要做的事完全不同：一个是回去检查拼写，一个是换个地方找文件。
#[test]
fn wrong_path_says_not_found_not_empty() {
    let s = Sandbox::new("wrong-path");
    let bogus = s.root.join("拼错了的路径");
    let o = s.ferry(&[&bogus]);
    let t = text(&o);

    assert!(!o.status.success(), "找不到路径应该算失败");
    assert!(t.contains("找不到"), "要说清是路径找不到：{t}");
    assert!(!t.contains("是空的"), "不能把打错路径说成空文件夹：{t}");
}

#[test]
fn empty_folder_says_it_is_empty() {
    let s = Sandbox::new("empty");
    let d = s.dir("empty-dir");
    let o = s.ferry(&[&d]);
    let t = text(&o);

    assert!(!o.status.success());
    assert!(t.contains("是空的"), "要直说是空文件夹：{t}");
    assert_eq!(
        t.matches("空的").count(),
        1,
        "同一件事只说一遍，别啰嗦：{t}"
    );
}

#[test]
fn unknown_format_is_named_as_unknown() {
    let s = Sandbox::new("unknown");
    let f = s.file("笔记.txt", b"hello");
    let o = s.ferry(&[&f]);
    let t = text(&o);

    assert!(!o.status.success());
    assert!(t.contains("不认识"), "要说是格式不认识：{t}");
    assert!(t.contains("mp3"), "顺带告诉他我认哪些：{t}");
}

/// 已传记录有坏行要提醒；零坏行时不能反过来说有坏行。
#[test]
fn bad_sent_log_warns_but_clean_log_is_quiet() {
    let s = Sandbox::new("sent-warning");
    let sent = s.home().join(".ferry/sent.txt");
    let _ = s.file("home/.ferry/keep", b"");
    std::fs::write(&sent, "not-a-fingerprint\n").unwrap();

    let o = s.ferry_args(&[]);
    let t = text(&o);
    assert!(t.contains("1 行损坏已忽略"), "有坏行要提示：{t}");

    std::fs::write(&sent, format!("{}\n", "a".repeat(64))).unwrap();
    let o = s.ferry_args(&[]);
    let t = text(&o);
    assert!(!t.contains("已传记录里有"), "没有坏行就不能提坏行：{t}");
}

/// 回归：普通 JSON 不能冒充训练计划，并要告诉用户为什么、给模板命令。
#[test]
fn random_json_is_not_mistaken_for_a_plan() {
    let s = Sandbox::new("random-json");
    let f = s.file("notes.json", br#"{"hello":"world"}"#);
    let o = s.ferry(&[&f]);
    let t = text(&o);

    assert!(!o.status.success());
    assert!(t.contains("不是训练计划"), "要说清不是训练计划：{t}");
    assert!(
        t.contains("ferry workout --example"),
        "要给能直接改的模板：{t}"
    );
    assert!(!t.contains("— 训练计划 —"), "不能误判成训练计划：{t}");
    assert!(!t.contains("编好了"), "不能拿普通 JSON 去编 FIT：{t}");
}

/// 直接给 `ferry plan.json` 也走主入口：识别成训练计划并编译，
/// 不再要求先记住 `ferry workout`。
/// 真插着表时跳过，避免测试往用户的手表里写东西。
#[test]
fn bare_ferry_recognizes_a_plan_json() {
    if ferry::usb::scan() != ferry::usb::Verdict::NoDevice {
        eprintln!("跳过：USB 上可能有真设备，不拿它当测试靶子");
        return;
    }
    let s = Sandbox::new("bare-plan");
    let temp_fit = std::env::temp_dir().join("plan.ferry-workout.fit");
    let _ = std::fs::remove_file(&temp_fit);
    let plan = s.file("plan.json", PLAN_JSON.as_bytes());
    let o = s.ferry(&[&plan]);
    let t = text(&o);

    assert!(
        t.contains("计划「800m x6 间歇」编好了"),
        "裸入口要认成训练计划并编译：{t}"
    );
    assert!(
        !t.contains("不认识的格式"),
        "认成计划后就不该再说不认识：{t}"
    );

    // 文件夹里的计划 JSON 也要认出来（和歌/记录/成绩单共用同一套路由）。
    let _ = s.file("drop/plan.json", PLAN_JSON.as_bytes());
    let drop = s.root.join("drop");
    let o = s.ferry(&[&drop]);
    let t = text(&o);
    assert!(t.contains("1 个训练计划"), "文件夹里要认出来：{t}");
    assert!(
        t.contains("计划「800m x6 间歇」编好了"),
        "文件夹里的计划也要被编译：{t}"
    );
    assert!(
        !temp_fit.exists(),
        "没送成时也不该在临时目录留下 FIT：{}",
        temp_fit.display()
    );
}

/// 跑步记录要认出来，并且在没有手表时说「差一步」，而不是报错吓人。
#[test]
fn gpx_is_recognized_and_waiting_for_watch_is_not_an_error() {
    let s = Sandbox::new("gpx");
    let f = s.file("run.gpx", GPX.as_bytes());
    let o = s.ferry(&[&f]);
    let t = text(&o);

    assert!(o.status.success(), "没插手表不该算失败：{t}");
    assert!(t.contains("跑步记录"), "要认出这是跑步记录：{t}");
    assert!(
        t.contains("插上手表") || t.contains("差一步") || t.contains("只差"),
        "要告诉用户下一步是插手表：{t}"
    );
    // 整理出来的文件要真落地
    let ready = s.home().join(".ferry/runs/ready");
    assert!(
        ready.is_dir(),
        "整理好的文件应该放在 {}：{t}",
        ready.display()
    );
}

/// 回归：音频太小被过滤时，要说清是「太小」，而不是甩一句「没找到手表」让人去查数据线。
#[test]
fn tiny_audio_is_explained_not_blamed_on_the_watch() {
    let s = Sandbox::new("tiny-audio");
    let f = s.file("铃声.mp3", &vec![0u8; 30_000]);
    let o = s.ferry(&[&f]);
    let t = text(&o);

    assert!(t.contains("500KB"), "要说清是文件太小：{t}");
    assert!(
        !t.contains("数据线"),
        "没歌可传时不要让人去插手表，问题不在这儿：{t}"
    );
}

/// 回归：缺日期失败时，屏幕上要给一条能直接复制、且带真实路径的命令。
/// 以前写的是「ferry 这张图 --date ...」，三个字是占位符，复制了跑不动。
#[test]
fn cert_without_date_gives_a_copyable_command() {
    let s = Sandbox::new("cert-no-date");
    let f = s.file(
        "证书.txt",
        r#"2026XIAN MARATHON
西安马拉松赛
2026
度小满西安马拉松赛
马拉松项目成绩证书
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
终点 FINISH 03:45:04"#
            .as_bytes(),
    );
    let path = f.to_str().unwrap();
    let o = s.ferry_args(&["run", "cert", "--text", path]);
    let t = text(&o);

    assert!(!o.status.success(), "缺日期算认不出来");
    assert!(
        t.contains("--date 2026-10-25"),
        "要给出补日期的下一条命令：{t}"
    );
    assert!(
        t.contains(path),
        "命令里得是真实路径，不能留「这张图」这种占位符：{t}"
    );
}

/// 一半路径存在、一半拼错：存在的照常处理，拼错的单独点名。
#[test]
fn mixed_good_and_missing_paths_still_process_the_good_ones() {
    let s = Sandbox::new("mixed");
    let good = s.file("run.gpx", GPX.as_bytes());
    let bad = s.root.join("没有这个文件.gpx");

    let o = s.ferry(&[&bad, &good]);
    let t = text(&o);

    assert!(t.contains("找不到"), "拼错的要单独点名：{t}");
    assert!(t.contains("跑步记录"), "好的那个要照常认出来：{t}");
}

/// 回归：没登录时那句提示，后面不能拖 `os error 2` 这种技术噪音。
/// 用户看到「先跑 ferry run login」就够了，再跟一条系统错误只会让人以为哪里坏了。
#[test]
fn not_logged_in_says_run_login_without_os_error_noise() {
    let s = Sandbox::new("relogin");
    let o = s.ferry_args(&["run", "cert", "--upload"]);
    let t = text(&o);

    assert!(!o.status.success(), "没登录就该失败退出：{t}");
    assert!(t.contains("ferry run login"), "要给出下一条命令：{t}");
    assert!(!t.contains("os error"), "不要把系统错误码甩给用户：{t}");
}

/// 假佳明：回一页活动列表就收工。只够核对这一条链路用。
fn fake_activity_server(body: String) -> String {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("起不来假服务器");
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let mut buf = [0_u8; 4096];
        let _ = sock.read(&mut buf);
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(resp.as_bytes());
    });
    format!("http://{addr}")
}

/// 没有 Personal API 密钥、只登录过：核对要能直接用登录态，不能再拿密钥拦人。
///
/// 这条路径是实测撞出来的——刚用 `--upload` 写进去两场，想核对，结果
/// `check` 让人先去网页生成密钥。写入和读回本来就是同一个令牌，没道理
/// 让用户为了看一眼结果再跑一趟网页。
#[test]
fn check_uses_login_session_when_no_api_key() {
    let s = Sandbox::new("check-session");
    let home = s.home();

    std::fs::create_dir_all(home.join(".ferry/runs")).unwrap();
    std::fs::write(
        home.join(".ferry/runs/races.json"),
        r#"[
          {"race":"2026宝源-金澜榆林马拉松","date":"2026-09-26","distance_m":42195.0,"duration_secs":12602},
          {"race":"2026度小满西安马拉松赛","date":"2026-10-18","distance_m":42195.0,"duration_secs":13504}
        ]"#,
    )
    .unwrap();
    std::fs::write(
        home.join(".ferry/connect.json"),
        r#"{"region":"cn","access_token":"fake","expires_at":9999999999,
            "display_name":"t","consumer_key":"k","consumer_secret":"s"}"#,
    )
    .unwrap();

    let base = fake_activity_server(
        r#"[
          {"activityId":667517444,"activityName":"2026宝源-金澜榆林马拉松","distance":42195.0,
           "duration":12602.0,"startTimeLocal":"2026-09-26 07:30:00","activityType":{"typeKey":"running"}},
          {"activityId":667517447,"activityName":"2026度小满西安马拉松赛","distance":42195.0,
           "duration":13504.0,"startTimeLocal":"2026-10-18 07:30:00","activityType":{"typeKey":"running"}}
        ]"#
        .to_string(),
    );

    let o = Command::new(env!("CARGO_BIN_EXE_ferry"))
        .env("HOME", &home)
        .env("FERRY_CONNECT_BASE", &base)
        .args(["run", "check"])
        .output()
        .expect("ferry 跑不起来");
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    assert!(
        t.contains("网页登录态"),
        "没密钥时要说明走的是哪条通道：{t}"
    );
    assert!(
        !t.contains("Personal API 密钥"),
        "登录过的人不该被密钥的事挡住：{t}"
    );
    assert!(t.contains("2/2 场已经在 Connect 里"), "{t}");
    assert!(
        t.contains("667517444"),
        "编号要打出来，方便人去网页上对：{t}"
    );
}

/// 还没有成绩单就想核对：先说清下一步是去识别，别让人对着空结果发呆。
#[test]
fn check_without_certs_points_to_cert_first() {
    let s = Sandbox::new("check-nocerts");
    let o = s.ferry_args(&["run", "check"]);
    let t = text(&o);

    assert!(!o.status.success(), "没东西可核对就该失败退出：{t}");
    assert!(t.contains("还没有成绩单记录"), "{t}");
    assert!(t.contains("ferry run cert"), "要给出下一条命令：{t}");
}

/// 既没登录、也没配密钥：两条路都要摆出来。
///
/// 只甩一句「还没配置密钥」等于把另一条（登录一次）藏了——而登录本来
/// 就是写入时必经的那一步，多数人手上已经有了。
#[test]
fn check_without_any_channel_names_both_ways() {
    let s = Sandbox::new("check-nochannel");
    let home = s.home();
    std::fs::create_dir_all(home.join(".ferry/runs")).unwrap();
    std::fs::write(
        home.join(".ferry/runs/races.json"),
        r#"[{"race":"某马拉松","date":"2026-09-26","distance_m":42195.0,"duration_secs":12602}]"#,
    )
    .unwrap();

    let o = s.ferry_args(&["run", "check"]);
    let t = text(&o);

    assert!(!o.status.success(), "{t}");
    assert!(t.contains("ferry run login"), "第一条路是登录：{t}");
    assert!(t.contains("Personal API Key"), "第二条路是官方密钥：{t}");
}

/// 账号里冒出条没跑过的记录，用户想知道「这是不是我导的」。
/// `list` 只敢答两件事：这条是 ferry 导的（走哪条路）、或者不是。
#[test]
fn list_marks_ferry_uploads_and_leaves_others_alone() {
    let s = Sandbox::new("list");
    let home = s.home();
    std::fs::create_dir_all(home.join(".ferry/runs")).unwrap();
    std::fs::write(
        home.join(".ferry/connect.json"),
        r#"{"region":"cn","access_token":"fake","expires_at":9999999999,
            "display_name":"t","consumer_key":"k","consumer_secret":"s"}"#,
    )
    .unwrap();

    // 用「今天」造数据，测试不会随日期过期。
    let today = chrono::Local::now().date_naive();
    let stamp = |h: u32, mi: u32| -> String {
        today
            .and_hms_opt(h, mi, 0)
            .unwrap()
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    };
    let ledger_ts = chrono::TimeZone::from_local_datetime(
        &chrono::Local,
        &today.and_hms_opt(7, 10, 0).unwrap(),
    )
    .single()
    .unwrap()
    .timestamp();
    std::fs::write(
        home.join(".ferry/runs.jsonl"),
        format!(
            r#"{{"start":{ledger_ts},"duration":600,"distance":1111,"channel":"connect","name":"run.tcx","at":0}}"#
        ),
    )
    .unwrap();

    let body = format!(
        r#"[{{"activityId":667520585,"activityName":"杭州市 跑步","distance":1111.9,
             "duration":600.0,"startTimeLocal":"{}","activityType":{{"typeKey":"running"}}}},
            {{"activityId":667618426,"activityName":"杭州市 - 基础训练","distance":4557.0,
             "duration":3269.0,"startTimeLocal":"{}","activityType":{{"typeKey":"running"}}}}]"#,
        stamp(7, 10),
        stamp(10, 30)
    );
    let base = fake_activity_server(body);

    let o = Command::new(env!("CARGO_BIN_EXE_ferry"))
        .env("HOME", &home)
        .env("FERRY_CONNECT_BASE", &base)
        .args(["run", "list", "--days", "7"])
        .output()
        .expect("ferry 跑不起来");
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    assert!(t.contains("667520585"), "每条都要带编号，才能拿去删：{t}");
    assert!(t.contains("667618426"), "{t}");
    assert!(
        t.contains("ferry 直传的"),
        "账本里有的那条要说清是怎么进去的：{t}"
    );
    assert!(
        t.contains("共 2 条，ferry 导过 1 条"),
        "要给出总数，别让人自己数：{t}"
    );
    assert!(
        t.contains("没标 ↑ 的那 1 条"),
        "「不是 ferry 导的」要说清有几条，不然等于没说：{t}"
    );
    assert!(
        t.contains("ferry run rm"),
        "看完了想知道怎么删，得有一条能照抄的命令：{t}"
    );
}

/// 账本是空的（换了电脑、或者刚清过）时，不能把「账本里没有」说成
/// 「不是 ferry 导的」——那是在冤枉自己，也是在骗用户。
#[test]
fn list_with_empty_ledger_does_not_accuse_anyone() {
    let s = Sandbox::new("list-empty");
    let home = s.home();
    std::fs::create_dir_all(home.join(".ferry/runs")).unwrap();
    std::fs::write(
        home.join(".ferry/connect.json"),
        r#"{"region":"cn","access_token":"fake","expires_at":9999999999,
            "display_name":"t","consumer_key":"k","consumer_secret":"s"}"#,
    )
    .unwrap();

    let today = chrono::Local::now().date_naive();
    let body = format!(
        r#"[{{"activityId":667520585,"activityName":"杭州市 跑步","distance":1111.9,
             "duration":600.0,"startTimeLocal":"{} 07:10:00","activityType":{{"typeKey":"running"}}}}]"#,
        today.format("%Y-%m-%d")
    );
    let base = fake_activity_server(body);

    let o = Command::new(env!("CARGO_BIN_EXE_ferry"))
        .env("HOME", &home)
        .env("FERRY_CONNECT_BASE", &base)
        .args(["run", "list"])
        .output()
        .expect("ferry 跑不起来");
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    assert!(t.contains("本地账本还是空的"), "账本空着要先说清：{t}");
    assert!(
        !t.contains("多半是手表自己记的"),
        "账本空着时不能把「账本里没有」当成「不是我导的」：{t}"
    );
}

/// 窗口里一条活动都没有：别打一张空表让人以为命令坏了。
#[test]
fn list_with_nothing_in_window_says_so() {
    let s = Sandbox::new("list-none");
    let home = s.home();
    std::fs::create_dir_all(home.join(".ferry/runs")).unwrap();
    std::fs::write(
        home.join(".ferry/connect.json"),
        r#"{"region":"cn","access_token":"fake","expires_at":9999999999,
            "display_name":"t","consumer_key":"k","consumer_secret":"s"}"#,
    )
    .unwrap();
    let base = fake_activity_server("[]".to_string());

    let o = Command::new(env!("CARGO_BIN_EXE_ferry"))
        .env("HOME", &home)
        .env("FERRY_CONNECT_BASE", &base)
        .args(["run", "list"])
        .output()
        .expect("ferry 跑不起来");
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    assert!(t.contains("一条活动都没有"), "{t}");
}

/// 竖排标题的证书，识别器只拣得到碎片（「长城马拉松嘉峪关」这种顺序都乱的）。
/// `--race` 给了就以人给的为准——名字错了比没认出来更难发现，因为
/// Connect 里看着像真的，没人会再去核。
#[test]
fn race_flag_overrides_what_the_reader_guessed() {
    let s = Sandbox::new("cert-race");
    let f = s.dir("cert").join("jyg.txt");
    std::fs::write(
        &f,
        "参赛号码：比赛项目：马拉松枪声成绩：04:03:13\n\
         2026年6月21日\n\
         42.195公里\n\
         净计时成绩 04:00:44\n",
    )
    .unwrap();

    let o = s.ferry_args(&[
        "run",
        "cert",
        "--dry-run",
        "--text",
        f.to_str().unwrap(),
        "--race",
        "2026嘉峪关长城马拉松",
    ]);
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    assert!(t.contains("2026嘉峪关长城马拉松"), "该用给的名称：{t}");
    assert!(
        !t.contains("参赛号码：比赛项目"),
        "机器猜的标签串不该出现：{t}"
    );
}

/// 同一份计划能导出 Intervals 文本，不需要插表。
#[test]
fn workout_intervals_exports_text_without_watch() {
    let s = Sandbox::new("workout-intervals");
    let plan = s.file(
        "plan.json",
        r#"{
  "name": "800m x6 间歇",
  "sport": "running",
  "steps": [
    { "name": "热身", "type": "time", "seconds": 600 },
    { "name": "间歇 800m", "type": "distance", "meters": 800 }
  ]
}"#
        .as_bytes(),
    );

    let o = s.ferry_args(&["workout", plan.to_str().unwrap(), "--format", "intervals"]);
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    assert!(t.contains("800m x6 间歇"), "{t}");
    assert!(t.contains("热身"), "{t}");
    assert!(t.contains("- 10m"), "{t}");
    assert!(t.contains("- 0.8km"), "{t}");
}

/// 播放清单用绝对路径和 CRLF，别让手表自己修路径写出幽灵歌单。
#[test]
fn playlist_uses_absolute_paths_and_crlf() {
    let s = Sandbox::new("playlist");
    let music = s.dir("music");
    std::fs::write(music.join("晴天.mp3"), vec![0u8; 600_000]).unwrap();
    std::fs::write(music.join("夜曲.mp3"), vec![1u8; 600_000]).unwrap();
    let out = s.dir("out");

    let o = s.ferry_args(&[
        "run",
        "playlist",
        music.to_str().unwrap(),
        "--name",
        "晨跑",
        "--out",
        out.to_str().unwrap(),
    ]);
    let t = text(&o);
    assert!(o.status.success(), "{t}");

    let body = std::fs::read(out.join("晨跑.m3u8")).unwrap();
    let body = String::from_utf8(body).unwrap();
    assert!(body.starts_with("#EXTM3U\r\n"), "清单头 {body:?}");
    assert!(body.contains("0:/MUSIC/晴天.mp3\r\n"), "{body:?}");
    assert!(body.contains("0:/MUSIC/夜曲.mp3\r\n"), "{body:?}");
}
const PLAN_JSON: &str = r#"{
  "name": "800m x6 间歇",
  "sport": "running",
  "steps": [
    { "name": "热身", "type": "time", "seconds": 600 },
    { "name": "间歇 800m", "type": "distance", "meters": 800 },
    { "name": "慢跑恢复 400m", "type": "distance", "meters": 400 },
    { "name": "放松", "type": "time", "seconds": 600 }
  ]
}"#;

/// `--example` 是用户/AI 写计划时的起点，打出来的必须是能直接喂回去的合法 JSON。
#[test]
fn workout_example_prints_valid_plan_json() {
    let s = Sandbox::new("workout-example");
    let o = s.ferry_args(&["workout", "--example"]);
    let stdout = String::from_utf8_lossy(&o.stdout);
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    let v: serde_json::Value = serde_json::from_str(&stdout).expect("示例得是合法 JSON");
    assert_eq!(v["name"], "800m x6 间歇");
    assert_eq!(v["sport"], "running");
    assert_eq!(v["steps"].as_array().map(Vec::len), Some(4));
    assert!(stdout.contains("\"seconds\": 600"), "{stdout}");
    assert!(stdout.contains("\"meters\": 800"), "{stdout}");
}

/// `--dry-run` 只验证和编译：既不落文件，也不碰手表。
#[test]
fn workout_dry_run_keeps_no_file_and_no_watch() {
    let s = Sandbox::new("workout-dry");
    let plan = s.file("plan.json", PLAN_JSON.as_bytes());
    let out = s.root.join("out.fit");
    let o = s.ferry_args(&[
        "workout",
        plan.to_str().unwrap(),
        "--dry-run",
        "--out",
        out.to_str().unwrap(),
    ]);
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    assert!(
        t.contains(
            "--dry-run：计划「800m x6 间歇」合法，编成 225 字节的 FIT workout，没写文件也没送表。"
        ),
        "{t}"
    );
    assert!(!out.exists(), "dry-run 不该写文件：{}", out.display());
}

/// `--out` 生成的 FIT 要能被佳明认出来：长度、header 长度、`.FIT` 魔数都得对。
#[test]
fn workout_out_writes_fit_with_magic_and_size() {
    let s = Sandbox::new("workout-out");
    let plan = s.file("plan.json", PLAN_JSON.as_bytes());
    let out = s.root.join("out.fit");
    let o = s.ferry_args(&[
        "workout",
        plan.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    assert!(
        t.contains(&format!(
            "计划「800m x6 间歇」编好了：{}（225 字节）",
            out.display()
        )),
        "{t}"
    );
    assert!(!t.contains("送进手表"), "指定 --out 不该碰手表：{t}");

    let bytes = std::fs::read(&out).unwrap();
    assert_eq!(bytes.len(), 225, "文件长度要和屏幕上报的对上");
    assert_eq!(bytes[0], 14, "FIT header 长度应为 14");
    assert_eq!(&bytes[8..12], b".FIT", "第 8~12 字节是 .FIT 魔数");
}

/// 给 AI 的指标包必须是一行、确定的数；没心率/距离不够算 VDOT 时写 null 不编造。
#[test]
fn run_metrics_prints_expected_json_for_gpx() {
    let s = Sandbox::new("metrics");
    let gpx = s.file("run.gpx", GPX.as_bytes());
    let o = s.ferry_args(&[
        "run",
        "metrics",
        gpx.to_str().unwrap(),
        "--as-of",
        "2026-09-01",
    ]);
    let stdout = String::from_utf8_lossy(&o.stdout);
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    let line = stdout.trim();
    assert!(!line.contains('\n'), "指标要压成一行：{line}");
    let v: serde_json::Value = serde_json::from_str(line).expect("指标得是合法 JSON");
    assert_eq!(v["as_of"], "2026-09-01");
    assert_eq!(v["activities"], 1);
    assert!(v["vdot"].is_null(), "距离不足 1km 不该算 VDOT：{line}");
    assert!(v["vdot_date"].is_null(), "{line}");
    assert!(
        v["note"]
            .as_str()
            .is_some_and(|n| n.contains("CTL/ATL") && n.contains("VDOT")),
        "{line}"
    );
    assert_eq!(v["ctl"].as_f64(), Some(0.24));
    assert_eq!(v["atl"].as_f64(), Some(1.33));
    assert_eq!(v["acwr"].as_f64(), Some(5.66));
    assert!(!t.contains("跳过"), "{t}");
}

/// 日期格式写错要给出能照着抄的格式与例子，不能默默按今天算。
#[test]
fn run_metrics_rejects_bad_date_with_format_hint() {
    let s = Sandbox::new("metrics-bad-date");
    let gpx = s.file("run.gpx", GPX.as_bytes());
    let out = s.root.join("metrics.json");
    let o = s.ferry_args(&[
        "run",
        "metrics",
        gpx.to_str().unwrap(),
        "--as-of",
        "2026/09/01",
        "--out",
        out.to_str().unwrap(),
    ]);
    let t = text(&o);

    assert!(!o.status.success(), "日期格式错就该失败退出：{t}");
    assert!(t.contains("日期写成 YYYY-MM-DD"), "{t}");
    assert!(t.contains("2026-12-13"), "要带一个能直接抄的例子：{t}");
    assert!(!out.exists(), "失败时不该留下输出文件：{}", out.display());
}

/// `--out` 写出去的指标要和屏幕上打印的是同一份 JSON。
#[test]
fn run_metrics_out_writes_same_json() {
    let s = Sandbox::new("metrics-out");
    let gpx = s.file("run.gpx", GPX.as_bytes());
    let screen = s.ferry_args(&[
        "run",
        "metrics",
        gpx.to_str().unwrap(),
        "--as-of",
        "2026-09-01",
    ]);
    assert!(screen.status.success(), "{}", text(&screen));
    let expected = String::from_utf8_lossy(&screen.stdout).trim().to_string();

    let out = s.root.join("metrics.json");
    let o = s.ferry_args(&[
        "run",
        "metrics",
        gpx.to_str().unwrap(),
        "--as-of",
        "2026-09-01",
        "--out",
        out.to_str().unwrap(),
    ]);
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    assert!(
        t.contains(&format!("写了 1 次运动的指标到 {}", out.display())),
        "{t}"
    );
    let body = std::fs::read_to_string(&out).unwrap();
    assert_eq!(body.trim_end(), expected, "文件内容要和屏幕输出一致");
    let v: serde_json::Value = serde_json::from_str(body.trim()).expect("文件里得是合法 JSON");
    assert_eq!(v["as_of"], "2026-09-01");
    assert_eq!(v["activities"], 1);
}

/// 默认摘要不带轨迹点（省 token、不泄露住处），没有心率就写 null。
#[test]
fn run_brief_prints_single_line_json_without_samples() {
    let s = Sandbox::new("brief");
    let gpx = s.file("run.gpx", GPX.as_bytes());
    let o = s.ferry_args(&["run", "brief", gpx.to_str().unwrap()]);
    let stdout = String::from_utf8_lossy(&o.stdout);
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    let line = stdout.trim();
    assert!(!line.contains('\n'), "摘要要压成一行：{line}");
    let v: serde_json::Value = serde_json::from_str(line).expect("摘要得是合法 JSON");
    assert_eq!(v["sport"], "跑步");
    assert_eq!(v["duration_secs"], 601);
    assert!(
        v.get("samples").is_none(),
        "默认不导轨迹，连 samples 键都不该有：{line}"
    );
    assert!(v["avg_hr"].is_null(), "没心率要写 null：{line}");
    assert!(v["max_hr"].is_null(), "{line}");
    assert!(
        v["source"].as_str().is_some_and(|s| s.contains("run.gpx")),
        "{line}"
    );
    assert_eq!(v["distance_km"].as_f64(), Some(0.29));
    assert_eq!(v["pace_secs_per_km"], 2082);
    assert_eq!(v["splits"].as_array().map(Vec::len), Some(0));
}

/// `--out` 写到文件时，屏幕上报条数和路径，文件以换行结尾方便命令行拼接。
#[test]
fn run_brief_out_writes_file_and_reports_count() {
    let s = Sandbox::new("brief-out");
    let gpx = s.file("run.gpx", GPX.as_bytes());
    let out = s.root.join("brief.json");
    let o = s.ferry_args(&[
        "run",
        "brief",
        gpx.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]);
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    assert!(
        t.contains(&format!("写了 1 条摘要到 {}", out.display())),
        "{t}"
    );
    let body = std::fs::read_to_string(&out).unwrap();
    assert!(body.ends_with('\n'), "文件要以换行结尾");
    let v: serde_json::Value = serde_json::from_str(body.trim()).expect("文件里得是合法 JSON");
    assert_eq!(v["duration_secs"], 601);
}

/// 空目录不是「系统坏了」：要说清没读到运动记录，并告诉用户给什么。
#[test]
fn run_brief_with_empty_dir_explains_no_record() {
    let s = Sandbox::new("brief-empty");
    let empty = s.dir("empty");
    let o = s.ferry_args(&["run", "brief", empty.to_str().unwrap()]);
    let t = text(&o);

    assert!(!o.status.success(), "没记录就失败退出：{t}");
    assert!(t.contains("没读到运动记录"), "{t}");
    assert!(t.contains("GPX / TCX / FIT"), "要告诉用户给什么：{t}");
    assert!(!t.contains("os error"), "别把系统错误码甩给用户：{t}");
    assert!(!t.contains("panicked"), "{t}");
}

/// 新子命令挂在 `run` 下面，不挤进顶层帮助；用户照着帮助敲就能找到。
#[test]
fn run_help_lists_new_subcommands_under_run() {
    let s = Sandbox::new("help-run");
    let run_help = text(&s.ferry_args(&["run", "--help"]));
    for wanted in ["metrics", "brief", "playlist"] {
        assert!(
            run_help.contains(wanted),
            "run --help 里要列出 `{wanted}`：{run_help}"
        );
    }
    let top = text(&s.ferry_args(&["--help"]));
    assert!(top.contains("workout"), "顶层帮助要列出训练计划入口：{top}");
    assert!(
        !top.contains("playlist"),
        "顶层帮助不该出现 `playlist`（它只在 run 下面）：{top}"
    );
}

/// 安装出来/跑起来的二进制版本必须和 Cargo.toml 里的一致，别让人猜用的是哪版。
#[test]
fn version_matches_cargo_manifest() {
    let s = Sandbox::new("version");
    let o = s.ferry_args(&["--version"]);
    let t = text(&o);

    assert!(o.status.success(), "{t}");
    assert_eq!(
        t.trim(),
        format!("ferry {}", env!("CARGO_PKG_VERSION")),
        "版本号要和 Cargo.toml 一致"
    );
}
