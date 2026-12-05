//! Pinyin initials, so a name can be typed the way a Chinese speaker reads
//! it: `wjj` finds 文件夹, `gz` finds 工作. Only the initials are matched, not
//! the whole syllable (`wjj` yes, `wenjianjia` no), which is what Total
//! Commander's "use pinyin" search does and what people type.
//!
//! The initial of a character comes from Windows' own zh-CN collation, which
//! sorts Han characters the way a pinyin dictionary does: the initials run in
//! alphabetical order through it, so comparing a character against one anchor
//! per initial tells which initial it belongs to. The answer is kept per
//! character in a lock-free table: a folder is filtered on every keystroke,
//! and each Han character should cost the comparison once.

use pinyin::ToPinyin;
use std::ops::Range;
use std::sync::atomic::{AtomicU8, Ordering};

/// First and last Han character the table covers: the CJK Unified Ideographs
/// block, which is where a file name's characters come from.
const FIRST: u32 = 0x4E00;
const LAST: u32 = 0x9FFF;

/// The initial of each Han character from `FIRST` to `LAST`, as a letter
/// number plus one; 0 means "not worked out yet". Atomic, so the filter and
/// the subfolder search can fill it from different threads without a lock.
static INITIALS: [AtomicU8; (LAST - FIRST + 1) as usize] =
    [const { AtomicU8::new(0) }; (LAST - FIRST + 1) as usize];

/// Whether `ch` is a Han character the table has an initial for.
pub(crate) fn is_han(ch: char) -> bool {
    (FIRST..=LAST).contains(&(ch as u32))
}

/// The initial of `ch`'s pinyin, lowercase (`文` -> `w`). `None` for anything
/// pinyin has no initial for: Latin letters and digits have none of their own
/// here, and kana, Cyrillic, symbols and rare Han outside the table have no
/// reading this can find.
pub(crate) fn initial(ch: char) -> Option<char> {
    if !is_han(ch) {
        return None;
    }
    let slot = &INITIALS[(ch as u32 - FIRST) as usize];
    let cached = slot.load(Ordering::Relaxed);
    if cached != 0 {
        return Some((b'a' + cached - 1) as char);
    }
    let letter = platform::initial(ch)?;
    slot.store(letter as u8 - b'a' + 1, Ordering::Relaxed);
    Some(letter)
}

/// How `text` is typed in initials: its ASCII letters and digits as they are,
/// each Han character as the initial of its pinyin, and nothing for the rest
/// (`文件夹 (2026)` -> `wjj(2026)`). Lowercase, since the filter ignores case.
/// `None` when there is no Han character to translate, which is most names:
/// the caller then has nothing new to try and no string to build.
pub(crate) fn initials(text: &str) -> Option<String> {
    if !text.chars().any(is_han) {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii() {
            out.push(ch.to_ascii_lowercase());
        } else if let Some(letter) = initial(ch) {
            out.push(letter);
        }
    }
    Some(out)
}

/// The full, tone-free pinyin of a name that contains Han characters.
/// Latin text and punctuation stay in place so mixed names can match too.
pub(crate) fn full(text: &str) -> Option<String> {
    if !text.chars().any(|ch| ch.to_pinyin().is_some()) {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if let Some(pinyin) = ch.to_pinyin() {
            out.push_str(pinyin.plain());
        } else {
            out.extend(ch.to_lowercase());
        }
    }
    Some(out)
}

/// Where `pattern` falls in `text` when the text is read in pinyin: the Han
/// characters whose initials spell it out (`wjj` -> 文件夹), and those whose
/// whole syllables do (`wenjianjia` -> 文件夹). Byte ranges into `text`, for
/// marking what a filter matched. Empty for a pattern that is not letters and
/// digits, which the filter only ever matches against the name itself.
pub(crate) fn matched_ranges(text: &str, pattern: &str) -> Vec<Range<usize>> {
    if pattern.is_empty()
        || !pattern.bytes().all(|byte| byte.is_ascii_alphanumeric())
        || !text
            .chars()
            .any(|ch| is_han(ch) || ch.to_pinyin().is_some())
    {
        return Vec::new();
    }
    // Each character of `text`: where it starts and how many bytes it takes.
    let chars: Vec<(usize, usize)> = text
        .char_indices()
        .map(|(start, ch)| (start, ch.len_utf8()))
        .collect();
    let needle: Vec<char> = pattern.chars().collect();
    let mut ranges = Vec::new();
    for whole in [false, true] {
        let (read, origin) = reading(text, whole);
        for (at, window) in read.windows(needle.len()).enumerate() {
            if window != needle {
                continue;
            }
            // The characters of the reading that took part, each once: a
            // syllable is several of them, all from the same character.
            let covered = &origin[at..at + needle.len()];
            for same in covered.chunk_by(|&first, &second| first == second) {
                let (start, len) = chars[same[0]];
                ranges.push(start..start + len);
            }
        }
    }
    ranges
}

/// `text` as [`initials`] or [`full`] reads it: the reading's characters, and
/// for each the index of the character of `text` it came from. A character
/// with nothing to read as (a space, in initials) contributes none.
fn reading(text: &str, whole: bool) -> (Vec<char>, Vec<usize>) {
    let mut read = Vec::new();
    let mut origin = Vec::new();
    for (index, ch) in text.chars().enumerate() {
        let syllable = whole.then(|| ch.to_pinyin()).flatten();
        if let Some(syllable) = syllable {
            read.extend(syllable.plain().chars());
        } else if whole {
            read.extend(ch.to_lowercase());
        } else if ch.is_ascii() {
            read.push(ch.to_ascii_lowercase());
        } else if let Some(letter) = initial(ch) {
            read.push(letter);
        } else {
            continue;
        }
        origin.extend(std::iter::repeat_n(index, read.len() - origin.len()));
    }
    (read, origin)
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod platform {
    //! Windows' zh-CN collation has no safe binding.

    use windows::Win32::Globalization::{COMPARE_STRING_FLAGS, CompareStringEx};
    use windows::core::w;

    /// One character per pinyin initial, in the order the initials run in a
    /// pinyin-sorted dictionary: `a` first, `z` last, with no `i`, `u` or `v`
    /// (no syllable starts with them). Each is a common character whose
    /// reading starts with that initial and with nothing else.
    const ANCHORS: [(char, char); 23] = [
        ('阿', 'a'),
        ('八', 'b'),
        ('擦', 'c'),
        ('搭', 'd'),
        ('蛾', 'e'),
        ('发', 'f'),
        ('嘎', 'g'),
        ('哈', 'h'),
        ('击', 'j'),
        ('喀', 'k'),
        ('拉', 'l'),
        ('妈', 'm'),
        ('拿', 'n'),
        ('哦', 'o'),
        ('啪', 'p'),
        ('七', 'q'),
        ('然', 'r'),
        ('撒', 's'),
        ('塌', 't'),
        ('挖', 'w'),
        ('昔', 'x'),
        ('压', 'y'),
        ('匝', 'z'),
    ];

    /// Which initial `ch` belongs to: the last anchor it sorts at or after.
    /// A character sorting before every anchor (not pinyin at all, or a
    /// reading newer Windows sorts elsewhere) keeps the first one, so it is
    /// still findable rather than dropped.
    pub fn initial(ch: char) -> Option<char> {
        let mut found = ANCHORS[0].1;
        for (anchor, letter) in ANCHORS {
            if compare(ch, anchor) < 0 {
                break;
            }
            found = letter;
        }
        Some(found)
    }

    // How the zh-CN dictionary orders two characters: negative when `a`
    // comes first, as `Ordering` reads.
    fn compare(a: char, b: char) -> i32 {
        let mut left = [0u16; 2];
        let mut right = [0u16; 2];
        let left_len = a.encode_utf16(&mut left).len();
        let right_len = b.encode_utf16(&mut right).len();
        // CompareStringEx answers 1 (less), 2 (equal) or 3 (greater); 0 is an
        // error, which reads as "not less" and keeps the search permissive.
        let result = unsafe {
            CompareStringEx(
                w!("zh-CN"),
                COMPARE_STRING_FLAGS(0),
                &left[..left_len],
                &right[..right_len],
                None,
                None,
                None,
            )
        };
        result.0 as i32 - 2
    }
}

#[cfg(not(windows))]
mod platform {
    /// No pinyin without Windows' collation: initials match nothing, and the
    /// rest of the filter works as it did.
    pub fn initial(_ch: char) -> Option<char> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn han_characters_give_the_initial_they_are_read_with() {
        assert_eq!(initial('文'), Some('w'));
        assert_eq!(initial('件'), Some('j'));
        assert_eq!(initial('夹'), Some('j'));
        assert_eq!(initial('工'), Some('g'));
        assert_eq!(initial('作'), Some('z'));
        assert_eq!(initial('一'), Some('y'));
        assert_eq!(initial('七'), Some('q'));
        assert_eq!(initial('中'), Some('z'));
        assert_eq!(initial('阿'), Some('a'));
        assert_eq!(initial('额'), Some('e'));
        assert_eq!(initial('欧'), Some('o'));
    }

    #[cfg(windows)]
    #[test]
    fn a_name_is_typed_in_its_initials_with_the_rest_left_alone() {
        // Han characters become initials; letters, digits and symbols stay.
        assert_eq!(initials("文件夹").as_deref(), Some("wjj"));
        assert_eq!(initials("工作报告.docx").as_deref(), Some("gzbg.docx"));
        assert_eq!(initials("项目A报告").as_deref(), Some("xmabg"));
        // Nothing to translate: no string is built at all.
        assert_eq!(initials("plain.txt"), None);
        assert_eq!(initials(""), None);
    }

    #[test]
    fn only_the_han_block_has_initials() {
        assert!(!is_han('a'));
        assert!(is_han('文'));
        assert_eq!(initial('a'), None);
        assert_eq!(initial('。'), None);
        assert_eq!(initial('ア'), None);
    }

    /// What `matched_ranges` marks, as the characters it picks.
    fn marked(text: &str, pattern: &str) -> Vec<String> {
        // Each reading answers on its own, so a character both spell out comes
        // twice; the list that marks it joins them.
        let mut marked = Vec::new();
        for range in matched_ranges(text, pattern) {
            let part = text[range].to_string();
            if !marked.contains(&part) {
                marked.push(part);
            }
        }
        marked
    }

    #[cfg(windows)]
    #[test]
    fn the_characters_whose_initials_spell_the_pattern_are_marked() {
        assert_eq!(marked("文件夹", "wjj"), ["文", "件", "夹"]);
        assert_eq!(marked("工作报告.docx", "bg"), ["报", "告"]);
        // Letters and digits in the name are read as themselves.
        assert_eq!(marked("项目A报告", "ab"), ["A", "报"]);
    }

    #[test]
    fn the_characters_whose_whole_syllables_spell_the_pattern_are_marked() {
        assert_eq!(marked("文件夹", "wenjianjia"), ["文", "件", "夹"]);
        // One syllable of it: only the character it belongs to.
        assert_eq!(marked("文件夹", "jian"), ["件"]);
        // A pattern that ends inside a syllable still marks that character.
        assert_eq!(marked("文件夹", "wenj"), ["文", "件"]);
    }

    #[test]
    fn nothing_is_marked_for_a_pattern_the_name_is_matched_by_itself() {
        // Not letters and digits: the filter reads it against the name.
        assert!(marked("工作报告.docx", "bg.").is_empty());
        assert!(marked("工作报告.docx", "*.docx").is_empty());
        // A name with nothing to read in pinyin: the name itself is the match.
        assert!(marked("readme.txt", "read").is_empty());
        assert!(marked("工作报告.docx", "zzz").is_empty());
    }
}
