//! Aligns two token lists by their longest common subsequence, walked from the front; used by the
//! word diff and correction learning.

/// One step of aligning two token lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignmentStep {
    /// `a[i]` and `b[j]` match.
    Same(usize, usize),
    /// `a[i]` has no match in `b`.
    OnlyInFirst(usize),
    /// `b[j]` has no match in `a`.
    OnlyInSecond(usize),
}

/// The steps that turn `a` into `b`; at a tie the token of `a` goes first.
pub fn steps<T>(a: &[T], b: &[T], same: impl Fn(&T, &T) -> bool) -> Vec<AlignmentStep> {
    let width = b.len() + 1;
    // lcs[i * width + j]: the longest common subsequence of a[i..] and b[j..].
    let mut lcs = vec![0_usize; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i * width + j] = if same(&a[i], &b[j]) {
                lcs[(i + 1) * width + j + 1] + 1
            } else {
                lcs[(i + 1) * width + j].max(lcs[i * width + j + 1])
            };
        }
    }

    let mut steps = Vec::with_capacity(a.len() + b.len());
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if same(&a[i], &b[j]) {
            steps.push(AlignmentStep::Same(i, j));
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
            steps.push(AlignmentStep::OnlyInFirst(i));
            i += 1;
        } else {
            steps.push(AlignmentStep::OnlyInSecond(j));
            j += 1;
        }
    }
    steps.extend((i..a.len()).map(AlignmentStep::OnlyInFirst));
    steps.extend((j..b.len()).map(AlignmentStep::OnlyInSecond));
    steps
}

#[cfg(test)]
mod tests {
    use super::*;
    use AlignmentStep::*;

    #[test]
    fn a_tie_takes_the_first_list_first() {
        assert_eq!(
            steps(&["x"], &["y"], |p, q| p == q),
            [OnlyInFirst(0), OnlyInSecond(0)]
        );
    }

    #[test]
    fn empty_lists() {
        assert!(steps::<&str>(&[], &[], |p, q| p == q).is_empty());
        assert_eq!(steps(&[], &["a"], |p, q| p == q), [OnlyInSecond(0)]);
        assert_eq!(steps(&["a"], &[], |p, q| p == q), [OnlyInFirst(0)]);
    }

    #[test]
    fn matches_walk_from_the_front() {
        assert_eq!(
            steps(&["a", "b", "c"], &["a", "c"], |p, q| p == q),
            [Same(0, 0), OnlyInFirst(1), Same(2, 1)]
        );
    }
}
