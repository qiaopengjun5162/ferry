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
}
