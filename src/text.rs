//! Readable plain text for descriptions some sources deliver as HTML.
//!
//! Pixiv and FANBOX return post bodies with `<br>` and `<a href>` markup while
//! Telegram wants text. Converting at the edge keeps stored descriptions as
//! close to the source as possible while every visible surface (cards, queue,
//! editor, captions) shows text a person can read.

/// Markers that mean a body arrived as HTML rather than as text somebody
/// typed. Deliberately narrow: an operator's literal `<script>` note, or a
/// mathematical `a < b`, must survive untouched.
pub fn looks_like_markup(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    ["<br", "<p>", "<p ", "</p>", "<div", "</div", "<a href"]
        .iter()
        .any(|marker| lower.contains(marker))
}

/// Flatten HTML into text: block tags become newlines, other tags disappear,
/// entities are decoded, and runs of blank lines are squeezed.
pub fn plain(raw: &str) -> String {
    let mut text = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        let after = &rest[start..];
        let Some(end) = after.find('>') else {
            // an unfinished tag is literal text, not markup
            text.push_str(after);
            rest = "";
            break;
        };
        let tag = after[1..end].trim().to_ascii_lowercase();
        let name = tag
            .trim_start_matches('/')
            .split(|character: char| character.is_whitespace() || character == '/')
            .next()
            .unwrap_or("");
        let closing = tag.starts_with('/');
        if name == "br" || (closing && matches!(name, "p" | "div" | "li" | "tr")) {
            text.push('\n');
        }
        rest = &after[end + 1..];
    }
    text.push_str(rest);

    let decoded = htmlescape::decode_html(&text)
        .unwrap_or(text)
        .replace('\r', "")
        .replace('\u{a0}', " ");

    let mut lines: Vec<&str> = Vec::new();
    for line in decoded.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            if !lines.last().is_some_and(|last| last.trim().is_empty()) {
                lines.push("");
            }
        } else {
            lines.push(line);
        }
    }
    while lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// `plain` when the body looks like source HTML, otherwise the original text.
pub fn plain_if_markup(raw: &str) -> String {
    if looks_like_markup(raw) {
        plain(raw)
    } else {
        raw.to_string()
    }
}

/// Search keys for a name or other text: lowercase Latin, folding common
/// accents and romanizing Cyrillic and Japanese kana. A second key collapses
/// long-vowel spellings, so "Yuki" also finds "ゆうき" and "Tokyo" finds
/// "とうきょう". Kanji have no single reading without a dictionary and stay
/// as written.
pub fn search_keys(value: &str) -> Vec<String> {
    let primary = romanize(value);
    let relaxed = relax_long_vowels(&primary);
    let mut keys = vec![primary];
    if !relaxed.is_empty() && !keys.contains(&relaxed) {
        keys.push(relaxed);
    }
    keys
}

fn romanize(value: &str) -> String {
    // Katakana shares the hiragana syllabary after shifting by U+0060.
    let chars: Vec<char> = value
        .chars()
        .flat_map(char::to_lowercase)
        .map(|ch| {
            if ('\u{30a1}'..='\u{30f6}').contains(&ch) {
                char::from_u32(ch as u32 - 0x60).unwrap_or(ch)
            } else {
                ch
            }
        })
        .collect();
    let mut out = String::with_capacity(value.len());
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch == 'っ' {
            // Sokuon doubles the next syllable's leading consonant: きっぷ → kippu.
            if let Some((next, _)) = kana_unit(&chars, index + 1)
                && let Some(first) = next.chars().next()
                && first.is_ascii_alphabetic()
                && !matches!(first, 'a' | 'i' | 'u' | 'e' | 'o' | 'n')
            {
                out.push(first);
            }
            index += 1;
            continue;
        }
        if ch == 'ー' {
            // Prolonged sound mark repeats the previous vowel.
            if let Some(last) = out.chars().next_back()
                && matches!(last, 'a' | 'i' | 'u' | 'e' | 'o')
            {
                out.push(last);
            }
            index += 1;
            continue;
        }
        if let Some((romaji, consumed)) = kana_unit(&chars, index) {
            out.push_str(romaji);
            index += consumed;
            continue;
        }
        if let Some(mapped) = cyrillic(ch) {
            out.push_str(mapped);
        } else if let Some(mapped) = latin_fold(ch) {
            out.push_str(mapped);
        } else if !('\u{0300}'..='\u{036f}').contains(&ch) {
            out.push(ch);
        }
        index += 1;
    }
    out
}

fn relax_long_vowels(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        let last = out.chars().next_back();
        let repeated = last == Some(ch) && matches!(ch, 'a' | 'i' | 'u' | 'e' | 'o');
        let long_o = ch == 'u' && last == Some('o');
        if !repeated && !long_o {
            out.push(ch);
        }
    }
    out
}

fn kana_unit(chars: &[char], index: usize) -> Option<(&'static str, usize)> {
    let current = *chars.get(index)?;
    let next = chars.get(index + 1).copied();
    if let Some(next) = next
        && let Some(romaji) = kana_pair(current, next)
    {
        return Some((romaji, 2));
    }
    kana_single(current).map(|romaji| (romaji, 1))
}

fn kana_pair(left: char, right: char) -> Option<&'static str> {
    Some(match (left, right) {
        ('き', 'ゃ') => "kya",
        ('き', 'ゅ') => "kyu",
        ('き', 'ょ') => "kyo",
        ('ぎ', 'ゃ') => "gya",
        ('ぎ', 'ゅ') => "gyu",
        ('ぎ', 'ょ') => "gyo",
        ('し', 'ゃ') => "sha",
        ('し', 'ゅ') => "shu",
        ('し', 'ょ') => "sho",
        ('し', 'ぇ') => "she",
        ('じ', 'ゃ') => "ja",
        ('じ', 'ゅ') => "ju",
        ('じ', 'ょ') => "jo",
        ('じ', 'ぇ') => "je",
        ('ち', 'ゃ') => "cha",
        ('ち', 'ゅ') => "chu",
        ('ち', 'ょ') => "cho",
        ('ち', 'ぇ') => "che",
        ('に', 'ゃ') => "nya",
        ('に', 'ゅ') => "nyu",
        ('に', 'ょ') => "nyo",
        ('ひ', 'ゃ') => "hya",
        ('ひ', 'ゅ') => "hyu",
        ('ひ', 'ょ') => "hyo",
        ('び', 'ゃ') => "bya",
        ('び', 'ゅ') => "byu",
        ('び', 'ょ') => "byo",
        ('ぴ', 'ゃ') => "pya",
        ('ぴ', 'ゅ') => "pyu",
        ('ぴ', 'ょ') => "pyo",
        ('み', 'ゃ') => "mya",
        ('み', 'ゅ') => "myu",
        ('み', 'ょ') => "myo",
        ('り', 'ゃ') => "rya",
        ('り', 'ゅ') => "ryu",
        ('り', 'ょ') => "ryo",
        ('ふ', 'ぁ') => "fa",
        ('ふ', 'ぃ') => "fi",
        ('ふ', 'ぇ') => "fe",
        ('ふ', 'ぉ') => "fo",
        ('う', 'ぃ') => "wi",
        ('う', 'ぇ') => "we",
        ('う', 'ぉ') => "wo",
        ('て', 'ぃ') => "ti",
        ('で', 'ぃ') => "di",
        ('ゔ', 'ぁ') => "va",
        ('ゔ', 'ぃ') => "vi",
        ('ゔ', 'ぇ') => "ve",
        ('ゔ', 'ぉ') => "vo",
        _ => return None,
    })
}

fn kana_single(ch: char) -> Option<&'static str> {
    Some(match ch {
        'あ' | 'ぁ' | 'ア' => "a",
        'い' | 'ぃ' => "i",
        'う' | 'ぅ' => "u",
        'え' | 'ぇ' => "e",
        'お' | 'ぉ' => "o",
        'か' => "ka",
        'き' => "ki",
        'く' => "ku",
        'け' => "ke",
        'こ' => "ko",
        'さ' => "sa",
        'し' => "shi",
        'す' => "su",
        'せ' => "se",
        'そ' => "so",
        'た' => "ta",
        'ち' => "chi",
        'つ' => "tsu",
        'て' => "te",
        'と' => "to",
        'な' => "na",
        'に' => "ni",
        'ぬ' => "nu",
        'ね' => "ne",
        'の' => "no",
        'は' => "ha",
        'ひ' => "hi",
        'ふ' => "fu",
        'へ' => "he",
        'ほ' => "ho",
        'ま' => "ma",
        'み' => "mi",
        'む' => "mu",
        'め' => "me",
        'も' => "mo",
        'や' | 'ゃ' => "ya",
        'ゆ' | 'ゅ' => "yu",
        'よ' | 'ょ' => "yo",
        'ら' => "ra",
        'り' => "ri",
        'る' => "ru",
        'れ' => "re",
        'ろ' => "ro",
        'わ' | 'ゎ' => "wa",
        'を' => "wo",
        'ん' => "n",
        'が' => "ga",
        'ぎ' => "gi",
        'ぐ' => "gu",
        'げ' => "ge",
        'ご' => "go",
        'ざ' => "za",
        'じ' => "ji",
        'ず' => "zu",
        'ぜ' => "ze",
        'ぞ' => "zo",
        'だ' => "da",
        'ぢ' => "ji",
        'づ' => "zu",
        'で' => "de",
        'ど' => "do",
        'ば' => "ba",
        'び' => "bi",
        'ぶ' => "bu",
        'べ' => "be",
        'ぼ' => "bo",
        'ぱ' => "pa",
        'ぴ' => "pi",
        'ぷ' => "pu",
        'ぺ' => "pe",
        'ぽ' => "po",
        'ゔ' => "vu",
        _ => return None,
    })
}

fn cyrillic(ch: char) -> Option<&'static str> {
    Some(match ch {
        'а' => "a",
        'б' => "b",
        'в' => "v",
        'г' | 'ґ' => "g",
        'д' => "d",
        'е' | 'э' => "e",
        'ё' => "yo",
        'ж' => "zh",
        'з' => "z",
        'и' | 'і' => "i",
        'й' => "y",
        'к' => "k",
        'л' => "l",
        'м' => "m",
        'н' => "n",
        'о' => "o",
        'п' => "p",
        'р' => "r",
        'с' => "s",
        'т' => "t",
        'у' | 'ў' => "u",
        'ф' => "f",
        'х' => "kh",
        'ц' => "ts",
        'ч' => "ch",
        'ш' => "sh",
        'щ' => "shch",
        'ъ' | 'ь' => "",
        'ы' => "y",
        'ю' => "yu",
        'я' => "ya",
        'ї' => "yi",
        'є' => "ye",
        'ј' => "j",
        'љ' => "lj",
        'њ' => "nj",
        'ћ' => "c",
        'ђ' => "dj",
        _ => return None,
    })
}

fn latin_fold(ch: char) -> Option<&'static str> {
    Some(match ch {
        'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'é' | 'è' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ę' => "e",
        'í' | 'ì' | 'î' | 'ï' | 'ī' | 'ĭ' | 'į' => "i",
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ō' | 'ŏ' | 'ø' => "o",
        'ú' | 'ù' | 'û' | 'ü' | 'ū' | 'ŭ' | 'ů' => "u",
        'ý' | 'ÿ' | 'ŷ' => "y",
        'ç' | 'ć' | 'č' | 'ĉ' => "c",
        'ñ' | 'ń' | 'ň' => "n",
        'š' | 'ś' | 'ŝ' | 'ş' => "s",
        'ž' | 'ź' | 'ż' => "z",
        'ł' | 'ĺ' | 'ľ' => "l",
        'ď' | 'đ' => "d",
        'ť' | 'ţ' => "t",
        'ř' => "r",
        'ğ' => "g",
        'æ' => "ae",
        'œ' => "oe",
        'ß' => "ss",
        'ı' => "i",
        'þ' => "th",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaks_and_entities_become_text() {
        assert_eq!(
            plain("line one<br />line two &amp; three"),
            "line one\nline two & three"
        );
        assert_eq!(plain("a<br>b<br/>c"), "a\nb\nc");
    }

    #[test]
    fn links_keep_their_label_and_lose_the_tag() {
        assert_eq!(
            plain(
                "FANBOX：<a href=\"https://x.test/p/1\" target=\"_blank\">https://x.test/p/1</a>"
            ),
            "FANBOX：https://x.test/p/1"
        );
    }

    #[test]
    fn paragraphs_and_lists_become_lines() {
        assert_eq!(
            plain("<p>first</p><p>second</p><div>third</div>"),
            "first\nsecond\nthird"
        );
    }

    #[test]
    fn blank_runs_and_nbsp_are_normalised() {
        assert_eq!(
            plain("one<br /><br /><br />two&nbsp;three"),
            "one\n\ntwo three"
        );
    }

    #[test]
    fn typed_text_is_left_alone() {
        let note = "A curated description & notes.\r\n\r\n</textarea><script>alert(1)</script>";
        assert!(!looks_like_markup(note));
        assert_eq!(plain_if_markup(note), note);
        assert_eq!(plain_if_markup("5 < 6 and a > b"), "5 < 6 and a > b");
    }

    #[test]
    fn a_cut_tag_is_literal_text() {
        assert_eq!(plain("one <br"), "one <br");
    }

    #[test]
    fn romanizes_kana_cyrillic_and_accents() {
        assert_eq!(romanize("ゆき"), "yuki");
        assert_eq!(romanize("ユキ"), "yuki");
        assert_eq!(romanize("ゆうき"), "yuuki");
        assert_eq!(romanize("とうきょう"), "toukyou");
        assert_eq!(romanize("きっぷ"), "kippu");
        assert_eq!(romanize("しゃしん"), "shashin");
        assert_eq!(romanize("ファイル"), "fairu");
        assert_eq!(romanize("ワールド"), "waarudo");
        assert_eq!(romanize("Юрий"), "yuriy");
        assert_eq!(romanize("Ёлка"), "yolka");
        assert_eq!(romanize("Счастливый"), "schastlivyy");
        assert_eq!(romanize("Café"), "cafe");
        assert_eq!(romanize("Yūki"), "yuki");
        assert_eq!(romanize("山田"), "山田", "kanji have no reliable reading");
    }

    #[test]
    fn search_keys_handle_long_vowels_and_prefixes() {
        assert!(search_keys("ゆうき").contains(&"yuki".to_string()));
        assert!(search_keys("とうきょう").contains(&"tokyo".to_string()));
        assert!(search_keys("Юрий").contains(&"yuriy".to_string()));
        assert!(search_keys("Café").iter().any(|key| key == "cafe"));
        assert_eq!(search_keys("Hello"), ["hello"]);
        // Matching is substring based, so typed prefixes work on either side.
        let keys = search_keys("Юрий");
        assert!(keys.iter().any(|key| key.contains("yur")));
        assert!(search_keys("ゆき").iter().any(|key| key.contains("yuk")));
    }
}
