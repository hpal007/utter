//! The text either side of a selection, cut from a field's whole value when the field cannot
//! be read by range.

use unicode_segmentation::UnicodeSegmentation;

/// Up to `bound` UTF-16 units before `location` and after the `length`-unit selection there,
/// counted as Accessibility counts them; clamped to the text, and never splitting a character
/// at the outer edges.
pub fn around(text: &str, location: i64, length: i64, bound: i64) -> (String, String) {
    let units: Vec<u16> = text.encode_utf16().collect();
    let total = units.len();
    let caret = usize::try_from(location.max(0)).unwrap_or(0).min(total);
    let selection_end = caret
        .saturating_add(usize::try_from(length.max(0)).unwrap_or(0))
        .min(total);
    let reach = usize::try_from(bound.max(0)).unwrap_or(0);
    let mut start = caret.saturating_sub(reach);
    let mut end = selection_end.saturating_add(reach).min(total);
    let clusters = cluster_starts(text);
    if start < caret {
        let (first_start, first_end) = cluster_at(&clusters, total, start);
        if first_start < start {
            start = first_end.min(caret);
        }
    }
    if end > selection_end {
        let (last_start, last_end) = cluster_at(&clusters, total, end - 1);
        if last_end > end {
            end = last_start.max(selection_end);
        }
    }
    (
        String::from_utf16_lossy(&units[start..caret]),
        String::from_utf16_lossy(&units[selection_end..end]),
    )
}

/// Each grapheme cluster's first UTF-16 offset, in order. CR LF counts as two, as macOS counts
/// composed character sequences: marks join a base, a line break never does.
fn cluster_starts(text: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut offset = 0;
    for cluster in text.graphemes(true) {
        starts.push(offset);
        if cluster == "\r\n" {
            starts.push(offset + 1);
        }
        offset += cluster.encode_utf16().count();
    }
    starts
}

/// The cluster holding UTF-16 unit `unit`, as (start, end).
fn cluster_at(starts: &[usize], total: usize, unit: usize) -> (usize, usize) {
    let index = starts.partition_point(|&s| s <= unit).saturating_sub(1);
    let start = starts.get(index).copied().unwrap_or(0);
    let end = starts.get(index + 1).copied().unwrap_or(total);
    (start, end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_combining_mark_is_kept_with_its_letter() {
        assert_eq!(around("ae\u{301}b", 3, 0, 1), (String::new(), "b".into()));
        assert_eq!(around("ae\u{301}b", 1, 0, 1), ("a".into(), String::new()));
    }

    #[test]
    fn a_window_may_end_between_cr_and_lf() {
        assert_eq!(around("a\r\nb", 1, 0, 1), ("a".into(), "\r".into()));
        assert_eq!(around("a\r\nb", 3, 0, 1), ("\n".into(), "b".into()));
    }
}
