//! 认东西：用户丢过来一个路径，先看清里面是什么，再决定送去哪。
//!
//! 这里只负责「看」，不负责「送」。分开是为了能在没有手表、没有网络的
//! 机器上测：给一堆路径，看它认成什么类，对不对。

use std::path::{Path, PathBuf};

/// 把终端里「拖进来的一行」拆成路径。
///
/// macOS 拖文件到终端窗口，插进去的不是干净路径，而是被转义过的：
/// `/Users/x/我的\ 歌.mp3`，或者被引号包起来，或者一次拖好几个。
/// 用户不知道自己在敲什么，所以我们得自己认。
///
/// 支持：反斜杠转义空格、单/双引号包裹、一次多个、`~` 开头。
pub fn parse_dropped(line: &str) -> Vec<PathBuf> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;

    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                } else {
                    cur.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                // 行尾孤零零一个反斜杠：不吞掉，原样留着
                '\\' => cur.push(chars.next().unwrap_or('\\')),
                ' ' | '\t' | '\r' | '\n' => {
                    // 空的地方不产生空路径：`''` 和连续空格都被这一句吃掉，
                    // 不用再额外记「这段是不是用户真的给了东西」。
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                _ => cur.push(ch),
            },
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }

    out.into_iter().map(expand_tilde).collect()
}

/// `~/下载` 这种要展开，否则当前目录下找不到一个叫 `~` 的文件夹。
fn expand_tilde(s: String) -> PathBuf {
    if s == "~" {
        return std::env::var_os("HOME").map_or_else(|| PathBuf::from(&s), PathBuf::from);
    }
    if let Some(rest) = s.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(s)
}

/// 一次「看一眼」的结果：各有多少个，够决定走哪条路了。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Contents {
    pub music: usize,
    pub runs: usize,
    pub images: usize,
    pub workouts: usize,
    /// 认识但用不上的（文档、视频之类），不报错，只是不处理
    pub other: usize,
}

impl Contents {
    /// 里面有能做的事吗
    pub fn has_work(&self) -> bool {
        self.music + self.runs + self.images + self.workouts > 0
    }

    /// 一句话说清看到了什么，用户不用看懂文件类型也能确认「它认对了没有」
    pub fn say(&self) -> String {
        let mut parts = Vec::new();
        if self.music > 0 {
            parts.push(format!("{} 首歌", self.music));
        }
        if self.runs > 0 {
            parts.push(format!("{} 个跑步记录", self.runs));
        }
        if self.images > 0 {
            parts.push(format!("{} 张成绩单", self.images));
        }
        if self.workouts > 0 {
            parts.push(format!("{} 个训练计划", self.workouts));
        }
        if parts.is_empty() {
            if self.other > 0 {
                return "这些都是不认识的格式".into();
            }
            return "这里什么都没有".into();
        }
        parts.join("、")
    }
}

/// 单个文件属于哪一类。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Music,
    Runs,
    Image,
    Workout,
    Other,
}

const AUDIO: &[&str] = &[
    "mp3", "flac", "m4a", "aac", "wav", "aiff", "aif", "ogg", "opus", "wma", "ape", "m4b",
];
const TRACKS: &[&str] = &["gpx", "tcx", "zip", "fit", "kml"];
const PICS: &[&str] = &[
    "jpg", "jpeg", "png", "heic", "heif", "webp", "tif", "tiff", "bmp",
];

fn ext_of(p: &Path) -> String {
    p.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

pub fn kind_of(p: &Path) -> Kind {
    let e = ext_of(p);
    if AUDIO.contains(&e.as_str()) {
        Kind::Music
    } else if TRACKS.contains(&e.as_str()) {
        Kind::Runs
    } else if PICS.contains(&e.as_str()) {
        Kind::Image
    } else {
        Kind::Other
    }
}

/// 单个文件的最终分类：扩展名先分，`.json` 再看内容是不是合法训练计划。
fn classify(p: &Path) -> Kind {
    match kind_of(p) {
        Kind::Other if crate::workout::is_plan_file(p) => Kind::Workout,
        k => k,
    }
}

/// 认一批路径。目录会往下翻几层；只有 `.json` 会读内容判训练计划，其余只数不读。
pub fn survey(paths: &[PathBuf]) -> Contents {
    let mut c = Contents::default();
    for p in paths {
        walk(p, 0, &mut c, &mut 0usize);
    }
    c
}

/// 这些路径里哪些根本不存在。
///
/// 打错路径和「文件夹是空的」必须分开说：前者是用户拼错了，后者是里面真的没东西。
/// 之前两者都落到「这里什么都没有」，用户对着一个拼错的路径不知道怎么改。
pub fn missing(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths.iter().filter(|p| !p.exists()).cloned().collect()
}

/// 把某一类文件挑出来（目录也会翻）。给「认成绩单」这种需要逐个文件的场景用。
pub fn collect(paths: &[PathBuf], want: Kind) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in paths {
        collect_walk(p, want, 0, &mut out);
    }
    out.sort();
    out
}

/// 翻太深的目录没意义，用户也不会把歌藏到第五层。
const MAX_DEPTH: usize = 4;
/// 数量到这儿就够判断了，不必为了一个提示把几万个文件数完。
const MAX_FILES: usize = 20000;

fn walk(p: &Path, depth: usize, c: &mut Contents, seen: &mut usize) {
    if *seen >= MAX_FILES {
        return;
    }
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    // 隐藏文件、包目录、以及常见的垃圾目录不必进去
    if name.starts_with('.') || name == "node_modules" || name == "__MACOSX" {
        return;
    }
    let meta = match std::fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(_) => return,
    };
    if meta.is_dir() {
        // 深度只在「还要不要往下一层翻」时判断。
        // 放在函数入口会把「第 MAX_DEPTH 层目录里的文件」也一起丢掉——
        // 那些文件是上一层目录枚举出来的，多算了一层深度。
        if depth > MAX_DEPTH {
            return;
        }
        let rd = match std::fs::read_dir(p) {
            Ok(r) => r,
            Err(_) => return,
        };
        for e in rd.flatten() {
            *seen += 1;
            if *seen >= MAX_FILES {
                return;
            }
            walk(&e.path(), depth + 1, c, seen);
        }
        return;
    }
    if !meta.is_file() {
        return;
    }
    match classify(p) {
        Kind::Music => c.music += 1,
        Kind::Runs => c.runs += 1,
        Kind::Image => c.images += 1,
        Kind::Workout => c.workouts += 1,
        Kind::Other => c.other += 1,
    }
}

fn collect_walk(p: &Path, want: Kind, depth: usize, out: &mut Vec<PathBuf>) {
    if out.len() >= MAX_FILES {
        return;
    }
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.starts_with('.') || name == "node_modules" || name == "__MACOSX" {
        return;
    }
    let meta = match std::fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(_) => return,
    };
    if meta.is_dir() {
        if depth > MAX_DEPTH {
            return;
        }
        if let Ok(rd) = std::fs::read_dir(p) {
            for e in rd.flatten() {
                collect_walk(&e.path(), want, depth + 1, out);
            }
        }
        return;
    }
    if meta.is_file() && classify(p) == want {
        out.push(p.to_path_buf());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ferry-route-{name}"));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn dropped_path_with_escaped_space() {
        // macOS 拖进来长这样：空格前面多一个反斜杠
        let got = parse_dropped("/Users/x/我的\\ 歌.mp3\n");
        assert_eq!(got, vec![PathBuf::from("/Users/x/我的 歌.mp3")]);
    }

    #[test]
    fn dropped_paths_quoted_and_multiple() {
        let got = parse_dropped("'/Users/x/a b.mp3' \"/Users/x/c d.jpg\"\n");
        assert_eq!(
            got,
            vec![
                PathBuf::from("/Users/x/a b.mp3"),
                PathBuf::from("/Users/x/c d.jpg")
            ]
        );
    }

    #[test]
    fn dropped_text_that_is_not_a_path_still_comes_back() {
        // 用户可能手敲了一个文件名。这里不做存在性判断，那是 missing() 的事。
        assert_eq!(parse_dropped("跑.FIT\n"), vec![PathBuf::from("跑.FIT")]);
    }

    #[test]
    fn dropped_tilde_expands_to_home() {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap();
        assert_eq!(parse_dropped("~/下载\n"), vec![home.join("下载")]);
        assert_eq!(parse_dropped("~\n"), vec![home]);
    }

    #[test]
    fn empty_line_gives_nothing_so_we_can_exit() {
        // 向导靠这个判断「用户想走了」，绝不能返回一个空路径
        assert!(parse_dropped("\n").is_empty());
        assert!(parse_dropped("   \t \n").is_empty());
        assert!(parse_dropped("").is_empty());
    }

    #[test]
    fn kinds_by_extension_upcase_too() {
        assert_eq!(kind_of(Path::new("a.mp3")), Kind::Music);
        assert_eq!(kind_of(Path::new("A.MP3")), Kind::Music);
        assert_eq!(kind_of(Path::new("跑.FIT")), Kind::Runs);
        assert_eq!(kind_of(Path::new("咕咚.zip")), Kind::Runs);
        assert_eq!(kind_of(Path::new("证书.PNG")), Kind::Image);
        assert_eq!(kind_of(Path::new("readme.md")), Kind::Other);
        assert_eq!(kind_of(Path::new("没有扩展名")), Kind::Other);
    }

    #[test]
    fn survey_counts_a_mixed_folder() {
        let d = tmp("mixed");
        std::fs::write(d.join("a.mp3"), b"x").unwrap();
        std::fs::write(d.join("b.flac"), b"x").unwrap();
        std::fs::write(d.join("run.gpx"), b"x").unwrap();
        std::fs::write(d.join("成绩.jpg"), b"x").unwrap();
        std::fs::write(d.join("说明.txt"), b"x").unwrap();
        // 藏起来的目录不数
        std::fs::create_dir_all(d.join("__MACOSX")).unwrap();
        std::fs::write(d.join("__MACOSX/._a.mp3"), b"x").unwrap();

        let c = survey(std::slice::from_ref(&d));
        assert_eq!(c.music, 2);
        assert_eq!(c.runs, 1);
        assert_eq!(c.images, 1);
        assert_eq!(c.other, 1, ".txt 算认识但用不上，隐藏目录不算");
        assert!(c.has_work());
        assert_eq!(c.say(), "2 首歌、1 个跑步记录、1 张成绩单");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn empty_or_unknown_is_said_plainly() {
        let d = tmp("empty");
        let c = survey(std::slice::from_ref(&d));
        assert!(!c.has_work());
        assert_eq!(c.say(), "这里什么都没有");

        let e = tmp("unknown");
        std::fs::write(e.join("x.pdf"), b"x").unwrap();
        let c = survey(std::slice::from_ref(&e));
        assert!(!c.has_work());
        assert_eq!(c.say(), "这些都是不认识的格式");
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&e);
    }

    #[test]
    fn single_file_works_without_a_folder() {
        let d = tmp("one");
        let f = d.join("证书.jpg");
        std::fs::write(&f, b"x").unwrap();
        let c = survey(&[f]);
        assert_eq!(c.images, 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn collect_finds_the_right_files_only() {
        let d = tmp("collect");
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("a.jpg"), b"x").unwrap();
        std::fs::write(d.join("sub/b.PNG"), b"x").unwrap();
        std::fs::write(d.join("sub/c.mp3"), b"x").unwrap();

        let got = collect(std::slice::from_ref(&d), Kind::Image);
        let names: Vec<String> = got
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["a.jpg", "b.PNG"]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 三种东西只要有一种，就说明「有活要干」。
    ///
    /// 单独测每一种，是因为变异测试发现：只测混合文件夹时，
    /// `music + runs + images` 把 `+` 改成 `-` 竟然也照样通过——
    /// 那个测试里 music 刚好大于 0，减出来还是正数。
    #[test]
    fn has_work_counts_each_kind_on_its_own() {
        assert!(
            Contents {
                music: 1,
                ..Default::default()
            }
            .has_work()
        );
        assert!(
            Contents {
                runs: 1,
                ..Default::default()
            }
            .has_work()
        );
        assert!(
            Contents {
                images: 1,
                ..Default::default()
            }
            .has_work()
        );
        assert!(
            Contents {
                workouts: 1,
                ..Default::default()
            }
            .has_work()
        );
        assert!(
            !Contents {
                other: 3,
                ..Default::default()
            }
            .has_work(),
            "认识但用不上的东西，不算有活"
        );
    }

    #[test]
    fn plan_json_is_counted_as_workout_only_when_valid() {
        let d = tmp("plans");
        let good = d.join("plan.json");
        std::fs::write(
            &good,
            r#"{
  "name": "800m x6 间歇",
  "sport": "running",
  "steps": [
    { "name": "热身", "type": "time", "seconds": 600 },
    { "name": "间歇 800m", "type": "distance", "meters": 800 }
  ]
}"#,
        )
        .unwrap();
        std::fs::write(d.join("notes.json"), r#"{"hello":"world"}"#).unwrap();

        let c = survey(std::slice::from_ref(&d));
        assert_eq!(c.workouts, 1, "合法计划 JSON 要数成训练计划");
        assert_eq!(c.other, 1, "普通 JSON 仍算不认识");
        assert_eq!(c.say(), "1 个训练计划");
        assert_eq!(collect(std::slice::from_ref(&d), Kind::Workout), vec![good]);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 回归（变异测试抓出来的）：三种要跳过的目录，必须各自都能拦住。
    ///
    /// 原来只测了 `__MACOSX`，把 `||` 改成 `&&` 也照样过——
    /// 因为那个测试里没有一个目录是「只满足一个条件」的。
    /// 真实后果：用户拖一个带 `.git` 的文件夹，几万个对象会被一个个数进去。
    #[test]
    fn each_junk_folder_is_skipped_by_itself() {
        for junk in [".git", "node_modules", "__MACOSX"] {
            let d = tmp(&format!("junk-{junk}"));
            let inside = d.join(junk);
            std::fs::create_dir_all(&inside).unwrap();
            std::fs::write(inside.join("藏起来的.mp3"), b"x").unwrap();

            let c = survey(std::slice::from_ref(&d));
            assert_eq!(c.music, 0, "{junk} 里的东西不该被数进去");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    /// 回归（变异测试抓出来的）：深度上限必须真的生效。
    ///
    /// 第 4 层要数得到，第 5 层要数不到。这样三种改坏的方式都会露馅：
    /// 不递增深度、`>` 改成 `>=`、或者把 `||` 改成 `&&`。
    #[test]
    fn depth_limit_stops_at_the_configured_layer() {
        let d = tmp("deep");
        let mut cur = d.clone();
        for i in 0..MAX_DEPTH {
            cur = cur.join(format!("l{i}"));
        }
        std::fs::create_dir_all(&cur).unwrap();
        std::fs::write(cur.join("第4层.mp3"), b"x").unwrap();

        let deeper = cur.join("l5");
        std::fs::create_dir_all(&deeper).unwrap();
        std::fs::write(deeper.join("第5层.mp3"), b"x").unwrap();

        let c = survey(std::slice::from_ref(&d));
        assert_eq!(c.music, 1, "第 4 层要数到，第 5 层不该进去");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 回归（变异测试抓出来的）：`collect` 必须和 `survey` 守同一套边界。
    ///
    /// 之前只测了 `survey`，`collect_walk` 的深度和垃圾目录判断就没人管：
    /// 后果是屏幕上说「3 首歌」、实际却收了 5 个，或者反过来漏收。
    #[test]
    fn collect_obeys_the_same_depth_and_junk_rules_as_survey() {
        let d = tmp("collect-rules");

        // 第 MAX_DEPTH 层目录里的文件：要收
        let mut cur = d.clone();
        for i in 0..MAX_DEPTH {
            cur = cur.join(format!("l{i}"));
        }
        std::fs::create_dir_all(&cur).unwrap();
        std::fs::write(cur.join("第4层.mp3"), b"x").unwrap();

        // 再深一层：不收
        let deeper = cur.join("l4");
        std::fs::create_dir_all(&deeper).unwrap();
        std::fs::write(deeper.join("第5层.mp3"), b"x").unwrap();

        // 垃圾目录：各自都不收
        for junk in ["node_modules", ".git"] {
            let j = d.join(junk);
            std::fs::create_dir_all(&j).unwrap();
            std::fs::write(j.join("不该收.mp3"), b"x").unwrap();
        }

        let got = collect(std::slice::from_ref(&d), Kind::Music);
        assert_eq!(got.len(), 1, "只该收到第 4 层那一个：{got:?}");
        assert!(got[0].ends_with("第4层.mp3"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// 回归：路径打错（不存在）不能被当成「文件夹是空的」。
    #[test]
    fn missing_paths_are_told_apart_from_empty_folders() {
        let d = tmp("missing");
        let empty = d.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let bogus = d.join("拼错了的路径");

        assert!(
            missing(std::slice::from_ref(&empty)).is_empty(),
            "空文件夹存在，只是里面没东西，不算「找不到」"
        );
        assert_eq!(missing(std::slice::from_ref(&bogus)), vec![bogus]);
        // 混合：存在的和不存在的分开返回，不互相影响
        assert_eq!(missing(&[empty, d.join("nope")]).len(), 1);

        let _ = std::fs::remove_dir_all(&d);
    }
}
