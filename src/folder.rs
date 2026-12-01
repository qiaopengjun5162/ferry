//! 手表上的三个媒体目录。佳明把「歌」「播客」「有声书」分开放，
//! 后两个会记住播放进度（下次接着放），所以选对目录很重要。

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetFolder {
    Music,
    Podcasts,
    Audiobooks,
}

impl TargetFolder {
    pub const ALL: [TargetFolder; 3] = [Self::Music, Self::Podcasts, Self::Audiobooks];

    /// 手表上的真实目录名
    pub fn dir_name(self) -> &'static str {
        match self {
            Self::Music => "Music",
            Self::Podcasts => "Podcasts",
            Self::Audiobooks => "Audiobooks",
        }
    }

    /// 界面上的中文名
    pub fn label(self) -> &'static str {
        match self {
            Self::Music => "音乐",
            Self::Podcasts => "播客",
            Self::Audiobooks => "有声书",
        }
    }

    /// 一句话说明这个目录适合放什么
    pub fn hint(self) -> &'static str {
        match self {
            Self::Music => "普通歌曲，从头听",
            Self::Podcasts => "播客，记住听到哪",
            Self::Audiobooks => "有声书，记住听到哪",
        }
    }

    /// 数字快捷键，界面上按 1/2/3 切换
    pub fn index(self) -> usize {
        match self {
            Self::Music => 0,
            Self::Podcasts => 1,
            Self::Audiobooks => 2,
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "music" | "m" | "音乐" => Some(Self::Music),
            "podcasts" | "podcast" | "p" | "播客" => Some(Self::Podcasts),
            "audiobooks" | "audiobook" | "a" | "有声书" => Some(Self::Audiobooks),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_aliases() {
        assert_eq!(
            TargetFolder::parse("Podcasts"),
            Some(TargetFolder::Podcasts)
        );
        assert_eq!(TargetFolder::parse("p"), Some(TargetFolder::Podcasts));
        assert_eq!(
            TargetFolder::parse("有声书"),
            Some(TargetFolder::Audiobooks)
        );
        assert_eq!(TargetFolder::parse("nope"), None);
    }

    #[test]
    fn dir_names_match_garmin_layout() {
        assert_eq!(TargetFolder::Music.dir_name(), "Music");
        assert_eq!(TargetFolder::Podcasts.dir_name(), "Podcasts");
        assert_eq!(TargetFolder::Audiobooks.dir_name(), "Audiobooks");
    }

    /// 三个目录的全部对外信息一张表钉住：目录名、中文名、说明、快捷键序号。
    /// 改错一格，用户看到的就是「按 2 进了有声书」或者「播客显示成音乐」。
    #[test]
    fn 三个目录的名字和序号都对得上() {
        let cases = [
            (TargetFolder::Music, "Music", "音乐", "普通歌曲，从头听", 0),
            (
                TargetFolder::Podcasts,
                "Podcasts",
                "播客",
                "播客，记住听到哪",
                1,
            ),
            (
                TargetFolder::Audiobooks,
                "Audiobooks",
                "有声书",
                "有声书，记住听到哪",
                2,
            ),
        ];
        for (folder, dir, label, hint, index) in cases {
            assert_eq!(folder.dir_name(), dir);
            assert_eq!(folder.label(), label);
            assert_eq!(folder.hint(), hint);
            assert_eq!(folder.index(), index);
        }
        // 界面上按 1/2/3 切换，顺序必须和序号一致
        assert_eq!(
            TargetFolder::ALL,
            [
                TargetFolder::Music,
                TargetFolder::Podcasts,
                TargetFolder::Audiobooks
            ]
        );
    }

    /// 每个别名都要认：命令行给 m / 播客 / audits… 都得落到对的目录。
    #[test]
    fn 每个别名都认() {
        let cases = [
            ("music", TargetFolder::Music),
            ("Music", TargetFolder::Music),
            ("M", TargetFolder::Music),
            ("音乐", TargetFolder::Music),
            ("podcasts", TargetFolder::Podcasts),
            ("podcast", TargetFolder::Podcasts),
            ("p", TargetFolder::Podcasts),
            ("播客", TargetFolder::Podcasts),
            ("audiobooks", TargetFolder::Audiobooks),
            ("audiobook", TargetFolder::Audiobooks),
            ("a", TargetFolder::Audiobooks),
            ("有声书", TargetFolder::Audiobooks),
            ("  播客  ", TargetFolder::Podcasts),
        ];
        for (raw, want) in cases {
            assert_eq!(TargetFolder::parse(raw), Some(want), "{raw:?}");
        }
        assert_eq!(TargetFolder::parse(""), None);
        assert_eq!(TargetFolder::parse("video"), None);
    }
}
