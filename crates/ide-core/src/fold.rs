//! Code folding: the foldable line ranges a language server reports, which of them are collapsed,
//! and the mapping between buffer lines and the rows the editor actually draws.
//!
//! A range `start..=end` (0-based lines) folds the way language servers mean it when the client
//! only supports whole-line folding: `start` stays visible, lines `start+1..=end` are hidden.
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FoldRange {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, Default)]
pub struct FoldState {
    /// Sorted by `start`, one per start line, `end > start`.
    ranges: Vec<FoldRange>,
    /// Start lines of the collapsed ranges.
    collapsed: BTreeSet<usize>,
    /// Merged, sorted, inclusive spans of hidden lines; derived from `collapsed`.
    hidden: Vec<(usize, usize)>,
}

impl FoldState {
    pub fn ranges(&self) -> &[FoldRange] {
        &self.ranges
    }

    /// Replace the foldable ranges (as `(start, end)` lines). Collapsed state survives for ranges
    /// that still start on the same line. Returns whether anything changed.
    pub fn set_ranges(&mut self, raw: impl IntoIterator<Item = (usize, usize)>, line_count: usize) -> bool {
        let mut ranges: Vec<FoldRange> = raw
            .into_iter()
            .filter(|&(s, e)| e > s && s < line_count)
            .map(|(start, end)| FoldRange { start, end: end.min(line_count.saturating_sub(1)) })
            .filter(|r| r.end > r.start)
            .collect();
        // One range per start line: the largest wins.
        ranges.sort_by(|a, b| a.start.cmp(&b.start).then(b.end.cmp(&a.end)));
        ranges.dedup_by_key(|r| r.start);
        let collapsed: BTreeSet<usize> = self.collapsed.iter().copied().filter(|s| ranges.binary_search_by_key(s, |r| r.start).is_ok()).collect();
        if ranges == self.ranges && collapsed == self.collapsed {
            return false;
        }
        self.ranges = ranges;
        self.collapsed = collapsed;
        self.rebuild();
        true
    }

    fn rebuild(&mut self) {
        let mut spans: Vec<(usize, usize)> = self
            .collapsed
            .iter()
            .filter_map(|&s| self.range_at(s))
            .map(|r| (r.start + 1, r.end))
            .collect();
        spans.sort_unstable();
        let mut merged: Vec<(usize, usize)> = Vec::with_capacity(spans.len());
        for (a, b) in spans {
            match merged.last_mut() {
                Some(last) if a <= last.1 + 1 => last.1 = last.1.max(b),
                _ => merged.push((a, b)),
            }
        }
        self.hidden = merged;
    }

    /// The range that starts on `line`.
    pub fn range_at(&self, line: usize) -> Option<FoldRange> {
        self.ranges.binary_search_by_key(&line, |r| r.start).ok().map(|i| self.ranges[i])
    }

    pub fn is_foldable(&self, line: usize) -> bool {
        self.range_at(line).is_some()
    }

    pub fn is_collapsed(&self, line: usize) -> bool {
        self.collapsed.contains(&line)
    }

    /// The start line of the range the caret on `line` belongs to: a range starting on `line`
    /// itself, else the innermost one that encloses it.
    pub fn range_for(&self, line: usize) -> Option<usize> {
        if self.is_foldable(line) {
            return Some(line);
        }
        self.ranges.iter().take_while(|r| r.start < line).filter(|r| r.end >= line).map(|r| r.start).last()
    }

    /// Start lines of the ranges that contain `line`, innermost first.
    pub fn enclosing(&self, line: usize) -> Vec<usize> {
        let mut starts: Vec<usize> = self.ranges.iter().take_while(|r| r.start <= line).filter(|r| r.end >= line).map(|r| r.start).collect();
        starts.reverse();
        starts
    }

    pub fn has_collapsed(&self) -> bool {
        !self.hidden.is_empty()
    }

    pub fn is_hidden(&self, line: usize) -> bool {
        self.span_containing(line).is_some()
    }

    fn span_containing(&self, line: usize) -> Option<(usize, usize)> {
        let i = self.hidden.partition_point(|s| s.1 < line);
        self.hidden.get(i).copied().filter(|s| s.0 <= line)
    }

    /// Row on which `line` is drawn; a hidden line shares the row of the fold that hides it.
    pub fn row_of(&self, line: usize) -> usize {
        let mut hidden = 0;
        for &(a, b) in &self.hidden {
            if a > line {
                break;
            }
            hidden += b.min(line) - a + 1;
        }
        line - hidden
    }

    /// Buffer line drawn on `row`.
    pub fn line_of_row(&self, row: usize) -> usize {
        let mut line = row;
        for &(a, b) in &self.hidden {
            if a > line {
                break;
            }
            line += b - a + 1;
        }
        line
    }

    /// Number of rows needed for a buffer of `line_count` lines.
    pub fn row_count(&self, line_count: usize) -> usize {
        let hidden: usize = self.hidden.iter().filter(|s| s.0 < line_count).map(|&(a, b)| b.min(line_count - 1) - a + 1).sum();
        line_count.saturating_sub(hidden).max(1)
    }

    /// `line` itself when it is shown, else the first shown line after the fold that hides it.
    pub fn next_visible(&self, line: usize) -> usize {
        self.span_containing(line).map_or(line, |s| s.1 + 1)
    }

    /// The shown line at or before `line`.
    pub fn prev_visible(&self, line: usize) -> usize {
        self.span_containing(line).map_or(line, |s| s.0 - 1)
    }

    /// `(row, line)` for up to `count` consecutive rows starting at `first_row`.
    pub fn visible_lines(&self, first_row: usize, count: usize, line_count: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::with_capacity(count);
        let mut row = first_row;
        let mut line = self.line_of_row(first_row);
        while out.len() < count && line < line_count {
            out.push((row, line));
            row += 1;
            line = self.next_visible(line + 1);
        }
        out
    }

    /// Fold the range starting on `line`. Returns whether something changed.
    pub fn fold(&mut self, line: usize) -> bool {
        if self.is_foldable(line) && self.collapsed.insert(line) {
            self.rebuild();
            return true;
        }
        false
    }

    pub fn unfold(&mut self, line: usize) -> bool {
        if self.collapsed.remove(&line) {
            self.rebuild();
            return true;
        }
        false
    }

    pub fn toggle(&mut self, line: usize) -> bool {
        if self.is_collapsed(line) { self.unfold(line) } else { self.fold(line) }
    }

    pub fn fold_all(&mut self) -> bool {
        let all: BTreeSet<usize> = self.ranges.iter().map(|r| r.start).collect();
        if all == self.collapsed {
            return false;
        }
        self.collapsed = all;
        self.rebuild();
        true
    }

    pub fn unfold_all(&mut self) -> bool {
        if self.collapsed.is_empty() {
            return false;
        }
        self.collapsed.clear();
        self.rebuild();
        true
    }

    /// Unfold every collapsed range that hides `line`, so the caret can be shown there.
    pub fn reveal(&mut self, line: usize) -> bool {
        let before = self.collapsed.len();
        let ranges = &self.ranges;
        self.collapsed.retain(|&s| {
            let r = ranges[ranges.binary_search_by_key(&s, |r| r.start).unwrap()];
            !(s < line && line <= r.end)
        });
        if self.collapsed.len() == before {
            return false;
        }
        self.rebuild();
        true
    }

    /// The buffer gained (`delta > 0`) or lost lines right after `line`: move the ranges that lie below
    /// it, and stretch or shrink the ones around it, until the server sends fresh ones.
    pub fn shift_after(&mut self, line: usize, delta: isize) {
        if delta == 0 {
            return;
        }
        let shift = |v: usize| (v as isize + delta).max(0) as usize;
        let collapsed: Vec<usize> = self.collapsed.iter().copied().collect();
        let remap = |start: usize, end: usize| -> Option<(usize, usize)> {
            let (s, e) = if start > line {
                (shift(start), shift(end))
            } else if end > line {
                (start, shift(end))
            } else {
                (start, end)
            };
            (e > s).then_some((s, e))
        };
        let mut ranges = Vec::with_capacity(self.ranges.len());
        let mut kept = BTreeSet::new();
        for r in &self.ranges {
            if let Some((s, e)) = remap(r.start, r.end) {
                ranges.push(FoldRange { start: s, end: e });
                if collapsed.binary_search(&r.start).is_ok() {
                    kept.insert(s);
                }
            }
        }
        ranges.sort_by_key(|r| r.start);
        ranges.dedup_by_key(|r| r.start);
        self.ranges = ranges;
        self.collapsed = kept;
        self.rebuild();
    }

    /// Forget ranges that no longer fit a buffer of `line_count` lines.
    pub fn clamp(&mut self, line_count: usize) {
        if self.ranges.iter().all(|r| r.end < line_count) {
            return;
        }
        let raw: Vec<_> = self.ranges.iter().map(|r| (r.start, r.end)).collect();
        self.set_ranges(raw, line_count);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> FoldState {
        // 0: fn a() {        (0..=3)
        // 1:   if x {        (1..=2)
        // 2:     y
        // 3:   }
        // 4: }
        // 5: fn b() {        (5..=8)
        // ...
        let mut s = FoldState::default();
        assert!(s.set_ranges([(0, 3), (1, 2), (5, 8), (7, 7), (9, 2)], 10));
        s
    }

    #[test]
    fn invalid_and_duplicate_ranges_are_dropped() {
        let mut s = state();
        assert_eq!(s.ranges().iter().map(|r| (r.start, r.end)).collect::<Vec<_>>(), [(0, 3), (1, 2), (5, 8)]);
        assert!(!s.set_ranges([(5, 8), (0, 3), (1, 2), (5, 6)], 10), "same set, no change");
        s.set_ranges([(0, 50)], 10);
        assert_eq!(s.ranges()[0].end, 9, "end clamped to the last line");
    }

    #[test]
    fn rows_skip_hidden_lines() {
        let mut s = state();
        assert_eq!(s.row_count(10), 10);
        assert!(s.fold(1));
        assert!(s.fold(5));
        // lines 2 and 6..=8 are hidden
        assert_eq!(s.row_count(10), 6);
        let lines: Vec<_> = (0..6).map(|r| s.line_of_row(r)).collect();
        assert_eq!(lines, [0, 1, 3, 4, 5, 9]);
        assert_eq!((0..10).map(|l| s.row_of(l)).collect::<Vec<_>>(), [0, 1, 1, 2, 3, 4, 4, 4, 4, 5]);
        assert!(s.is_hidden(2) && !s.is_hidden(1) && s.is_hidden(8) && !s.is_hidden(9));
        assert_eq!(s.visible_lines(1, 3, 10), [(1, 1), (2, 3), (3, 4)]);
        assert_eq!(s.visible_lines(4, 10, 10), [(4, 5), (5, 9)]);
        assert_eq!((s.next_visible(2), s.prev_visible(2), s.next_visible(6), s.prev_visible(7)), (3, 1, 9, 5));
    }

    #[test]
    fn nested_folds_merge_and_unfold_independently() {
        let mut s = state();
        s.fold(1);
        s.fold(0);
        assert_eq!(s.row_count(10), 7); // 1..=3 hidden
        assert_eq!(s.line_of_row(1), 4);
        assert!(s.unfold(0));
        assert!(s.is_hidden(2) && !s.is_hidden(3), "inner fold stays collapsed");
        assert!(s.fold_all());
        assert_eq!(s.row_count(10), 10 - 3 - 3);
        assert!(s.unfold_all() && !s.has_collapsed());
        assert_eq!(s.row_count(10), 10);
    }

    #[test]
    fn collapsed_state_survives_a_refresh_only_for_matching_starts() {
        let mut s = state();
        s.fold(1);
        s.fold(5);
        s.set_ranges([(1, 2), (6, 8)], 10);
        assert!(s.is_collapsed(1) && !s.is_collapsed(5) && !s.is_collapsed(6));
        assert!(s.is_hidden(2) && !s.is_hidden(7));
    }

    #[test]
    fn reveal_unfolds_what_hides_the_line() {
        let mut s = state();
        s.fold(0);
        s.fold(5);
        assert!(s.reveal(2));
        assert!(!s.is_collapsed(0) && s.is_collapsed(5));
        assert!(!s.reveal(5), "a fold start is never hidden by its own fold");
        assert!(!s.reveal(2));
    }

    #[test]
    fn range_for_prefers_a_range_starting_on_the_line_then_the_innermost() {
        let s = state();
        assert_eq!(s.range_for(0), Some(0));
        assert_eq!(s.range_for(2), Some(1));
        assert_eq!(s.range_for(3), Some(0));
        assert_eq!(s.range_for(4), None);
        assert_eq!(s.range_for(7), Some(5));
    }

    #[test]
    fn edits_shift_ranges_and_keep_collapsed_state() {
        let mut s = state();
        s.fold(5);
        s.shift_after(3, 2); // two lines inserted after line 3
        assert_eq!(s.ranges().iter().map(|r| (r.start, r.end)).collect::<Vec<_>>(), [(0, 3), (1, 2), (7, 10)]);
        assert!(s.is_collapsed(7) && s.is_hidden(10) && !s.is_hidden(6));
        s.shift_after(1, -3); // lines removed inside the first range
        assert!(s.ranges().iter().all(|r| r.end > r.start));
        s.clamp(5);
        assert!(s.ranges().iter().all(|r| r.end < 5));
    }
}
