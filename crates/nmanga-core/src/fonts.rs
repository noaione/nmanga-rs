//! Which fonts have the characters of a language.

/// The fonts that systems come with, the better ones first, with and without serifs.
pub type Families = [&'static [&'static str]; 2];
pub const JAPANESE: Families = [
    &[
        "Hiragino Mincho ProN",
        "Yu Mincho",
        "YuMincho",
        "BIZ UDMincho",
        "MS Mincho",
        "Noto Serif CJK JP",
        "Noto Serif JP",
        "Source Han Serif JP",
        "IPAexMincho",
        "IPAMincho",
    ],
    &[
        "Hiragino Sans",
        "Hiragino Kaku Gothic ProN",
        "Yu Gothic",
        "YuGothic",
        "BIZ UDGothic",
        "Meiryo",
        "MS Gothic",
        "Noto Sans CJK JP",
        "Noto Sans JP",
        "Source Han Sans JP",
        "IPAexGothic",
        "IPAGothic",
        "VL Gothic",
    ],
];
pub const SIMPLIFIED: Families = [
    &["Songti SC", "SimSun", "Noto Serif CJK SC", "Noto Serif SC"],
    &[
        "PingFang SC",
        "Hiragino Sans GB",
        "Microsoft YaHei",
        "SimHei",
        "Noto Sans CJK SC",
        "Noto Sans SC",
        "WenQuanYi Zen Hei",
    ],
];
pub const TRADITIONAL: Families = [
    &[
        "Songti TC",
        "PMingLiU",
        "MingLiU",
        "Noto Serif CJK TC",
        "Noto Serif TC",
    ],
    &[
        "PingFang TC",
        "Heiti TC",
        "Microsoft JhengHei",
        "Noto Sans CJK TC",
        "Noto Sans TC",
    ],
];
pub const KOREAN: Families = [
    &[
        "AppleMyungjo",
        "Batang",
        "Noto Serif CJK KR",
        "Noto Serif KR",
        "NanumMyeongjo",
    ],
    &[
        "Apple SD Gothic Neo",
        "Malgun Gothic",
        "Gulim",
        "Noto Sans CJK KR",
        "Noto Sans KR",
        "NanumGothic",
    ],
];

/// The fonts for the language with this tag, such as `ja-JP`.
pub fn of_language(tag: &str) -> Option<Families> {
    let tag = tag.trim().to_ascii_lowercase().replace('_', "-");
    let mut parts = tag.split('-');
    let language = parts.next()?;
    let traditional = |part: &str| matches!(part, "hant" | "tw" | "hk" | "mo");
    Some(match language {
        "ja" | "jpn" => JAPANESE,
        "ko" | "kor" => KOREAN,
        "zh" | "zho" | "chi" if parts.any(traditional) => TRADITIONAL,
        "zh" | "zho" | "chi" => SIMPLIFIED,
        "yue" => TRADITIONAL,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_has_its_fonts() {
        for (tag, found) in [
            ("ja", Some(JAPANESE)),
            ("JA_jp", Some(JAPANESE)),
            ("ko-KR", Some(KOREAN)),
            ("zh", Some(SIMPLIFIED)),
            ("zh-Hant-HK", Some(TRADITIONAL)),
            ("zh-TW", Some(TRADITIONAL)),
            ("en-JP", None),
            ("", None),
        ] {
            assert_eq!(of_language(tag), found, "{tag}");
        }
    }
}
