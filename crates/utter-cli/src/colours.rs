//! The colours plain output paints with, as 256-colour indexes so every terminal draws the same
//! whatever its theme does to the 16 basic ones, and text fitted to a width in columns.

use unicode_width::UnicodeWidthChar;

/// A command to type, in what the commands print.
pub(crate) const COMMAND: u8 = 117;

/// Done: a check that passes.
pub(crate) const GOOD: u8 = 114;

/// What failed.
pub(crate) const REC: u8 = 203;

/// What needs doing: a warning, a problem to fix.
pub(crate) const WARN: u8 = 215;

/// The columns `c` takes: two for a wide character, none for a combining mark.
fn columns(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// The columns `text` takes.
pub(crate) fn width(text: &str) -> usize {
    text.chars().map(columns).sum()
}

/// `text` split where it stops fitting in `width` columns: what fits, and the rest. The first
/// character always goes in the first part, so a too-narrow width still moves on.
pub(crate) fn cut_at_width(text: &str, width: usize) -> (&str, &str) {
    let mut used = 0;
    for (at, c) in text.char_indices() {
        let taken = columns(c);
        if at > 0 && used + taken > width {
            return text.split_at(at);
        }
        used += taken;
    }
    (text, "")
}

/// `text` in `width` columns, its end cut to "…" when it is longer: cut by columns, so a wide
/// character counts two and a combining mark stays with its letter.
pub(crate) fn fit(text: &str, width: usize) -> String {
    if self::width(text) <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    let room = width - 1;
    let (kept, _) = cut_at_width(text, room);
    // A first character wider than the room is not kept.
    let kept = if self::width(kept) > room { "" } else { kept };
    format!("{kept}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cut by columns: a wide character takes two, so a title in Japanese or with an emoji
    /// stays within its width, and a vowel sign stays with its letter.
    #[test]
    fn a_title_is_fitted_by_columns() {
        assert_eq!(fit("Design review", 20), "Design review");
        assert_eq!(fit("Design review", 7), "Design…");
        let japanese = fit("週次定例ミーティング", 9);
        assert!(width(&japanese) <= 9, "{japanese}");
        assert_eq!(japanese, "週次定例…");
        let emoji = fit("🚀 Launch planning", 6);
        assert!(width(&emoji) <= 6, "{emoji}");
        let hindi = fit("हिंदी मीटिंग", 4);
        assert!(width(&hindi) <= 4, "{hindi}");
        assert_eq!(fit("週", 1), "…", "too wide for the room left");
    }

    #[test]
    fn a_word_is_cut_where_it_stops_fitting() {
        assert_eq!(cut_at_width("abcdef", 3), ("abc", "def"));
        assert_eq!(cut_at_width("週次", 3), ("週", "次"));
        assert_eq!(cut_at_width("週", 1), ("週", ""));
    }
}
