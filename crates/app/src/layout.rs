//! 清單版面：把「第 pos 個可見項目」對應到內容座標，支援分組標題（可收合）。
//! 沒有分組時就是原本的等高行；有分組時每組 = 標題 + 自己的幾行。
use eframe::egui::{Pos2, Rect, Vec2};
use std::ops::Range;

/// 一個分組在 view 裡的區段
#[derive(Clone, Debug, PartialEq)]
pub struct GroupSpan {
    pub label: String,
    /// 在 view 中的起點
    pub start: usize,
    /// 在 view 中的項目數（收合時為 0）
    pub len: usize,
    /// 這組實際的項目數（收合時也算）
    pub total: usize,
    pub collapsed: bool,
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub per_line: usize,
    pub cell_w: f32,
    pub lh: f32,
    pub col_major: bool,
    pub n: usize,
    pub hdr_h: f32,
    /// 各組 (start, len, 標題頂端 y)
    spans: Vec<(usize, usize, f32)>,
    pub total_h: f32,
}

pub const GROUP_GAP: f32 = 6.0;

impl Default for Layout {
    fn default() -> Self {
        Layout::new(1, 100.0, 28.0, false, 0, &[], 0.0)
    }
}

impl Layout {
    pub fn new(per_line: usize, cell_w: f32, lh: f32, col_major: bool, n: usize, groups: &[GroupSpan], hdr_h: f32) -> Layout {
        let per_line = per_line.max(1);
        let mut spans = Vec::with_capacity(groups.len());
        let mut y = 0.0;
        if !col_major {
            for g in groups {
                spans.push((g.start, g.len, y));
                y += hdr_h + g.len.div_ceil(per_line) as f32 * lh + GROUP_GAP;
            }
        }
        let total_h = if spans.is_empty() { n.div_ceil(per_line) as f32 * lh } else { y };
        Layout { per_line, cell_w, lh, col_major, n, hdr_h, spans, total_h }
    }

    pub fn grouped(&self) -> bool {
        !self.spans.is_empty()
    }

    /// 內容大小（清單檢視為水平捲動）
    pub fn content_size(&self, width: f32) -> Vec2 {
        if self.col_major {
            Vec2::new(self.n.div_ceil(self.per_line) as f32 * self.cell_w, self.per_line as f32 * self.lh)
        } else {
            Vec2::new(width, self.total_h)
        }
    }

    fn span_of(&self, pos: usize) -> usize {
        // 最後一個 start <= pos 且 len > 0 的組
        let i = self.spans.partition_point(|s| s.0 <= pos).saturating_sub(1);
        let mut j = i;
        while j > 0 && (self.spans[j].1 == 0 || self.spans[j].0 > pos) {
            j -= 1;
        }
        j
    }

    /// 第 pos 個項目的矩形（內容座標）
    pub fn item_rect(&self, pos: usize) -> Rect {
        let sz = Vec2::new(self.cell_w, self.lh);
        if self.col_major {
            let (line, col) = (pos / self.per_line, pos % self.per_line);
            return Rect::from_min_size(Pos2::new(line as f32 * self.cell_w, col as f32 * self.lh), sz);
        }
        if self.spans.is_empty() {
            let (line, col) = (pos / self.per_line, pos % self.per_line);
            return Rect::from_min_size(Pos2::new(col as f32 * self.cell_w, line as f32 * self.lh), sz);
        }
        let (start, _, y0) = self.spans[self.span_of(pos)];
        let local = pos.saturating_sub(start);
        let (line, col) = (local / self.per_line, local % self.per_line);
        Rect::from_min_size(Pos2::new(col as f32 * self.cell_w, y0 + self.hdr_h + line as f32 * self.lh), sz)
    }

    /// 和內容座標矩形 r 相交的項目範圍（連續）
    pub fn range(&self, r: Rect) -> Range<usize> {
        let per = self.per_line;
        let n_lines = self.n.div_ceil(per);
        if self.col_major || self.spans.is_empty() {
            let (a, b) = if self.col_major {
                ((r.min.x / self.cell_w).floor().max(0.0) as usize, ((r.max.x / self.cell_w).ceil().max(0.0) as usize).min(n_lines))
            } else {
                ((r.min.y / self.lh).floor().max(0.0) as usize, ((r.max.y / self.lh).ceil().max(0.0) as usize).min(n_lines))
            };
            return (a * per).min(self.n)..(b * per).min(self.n);
        }
        let mut lo = usize::MAX;
        let mut hi = 0usize;
        for &(start, len, y0) in &self.spans {
            if len == 0 {
                continue;
            }
            let top = y0 + self.hdr_h;
            let lines = len.div_ceil(per);
            let bottom = top + lines as f32 * self.lh;
            if bottom < r.min.y || top > r.max.y {
                continue;
            }
            let a = ((r.min.y - top) / self.lh).floor().max(0.0) as usize;
            let b = (((r.max.y - top) / self.lh).ceil().max(0.0) as usize).min(lines);
            if a >= b {
                continue;
            }
            lo = lo.min(start + (a * per).min(len));
            hi = hi.max(start + (b * per).min(len));
        }
        if lo == usize::MAX {
            0..0
        } else {
            lo..hi.min(self.n)
        }
    }

    /// 和 r 相交的分組標題：(組索引, 標題矩形，內容座標)
    pub fn headers(&self, r: Rect, width: f32) -> Vec<(usize, Rect)> {
        self.spans
            .iter()
            .enumerate()
            .filter_map(|(i, &(_, _, y0))| {
                let hr = Rect::from_min_size(Pos2::new(0.0, y0), Vec2::new(width, self.hdr_h));
                (hr.max.y >= r.min.y && hr.min.y <= r.max.y).then_some((i, hr))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(label: &str, start: usize, len: usize, collapsed: bool) -> GroupSpan {
        GroupSpan { label: label.into(), start, len, total: len.max(1), collapsed }
    }

    #[test]
    fn ungrouped_matches_plain_rows() {
        let l = Layout::new(1, 500.0, 28.0, false, 100, &[], 30.0);
        assert_eq!(l.item_rect(3).min, Pos2::new(0.0, 84.0));
        assert_eq!(l.range(Rect::from_min_max(Pos2::new(0.0, 56.0), Pos2::new(10.0, 140.0))), 2..5);
        assert_eq!(l.total_h, 2800.0);
        // 格狀 4 欄
        let l = Layout::new(4, 100.0, 120.0, false, 10, &[], 30.0);
        assert_eq!(l.item_rect(5).min, Pos2::new(100.0, 120.0));
        assert_eq!(l.range(Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(10.0, 130.0))), 0..8);
    }

    #[test]
    fn grouped_rows_and_headers() {
        // 組 A：3 項、組 B（收合）：0 項、組 C：2 項
        let gs = [g("A", 0, 3, false), g("B", 3, 0, true), g("C", 3, 2, false)];
        let l = Layout::new(1, 400.0, 20.0, false, 5, &gs, 30.0);
        // A 標題 0..30，項目 30..90；B 標題 96..126；C 標題 132..162，項目 162..202
        assert_eq!(l.item_rect(0).min.y, 30.0);
        assert_eq!(l.item_rect(2).min.y, 70.0);
        assert_eq!(l.item_rect(3).min.y, 162.0);
        assert_eq!(l.item_rect(4).min.y, 182.0);
        assert_eq!(l.total_h, 3.0 * (30.0 + GROUP_GAP) + 5.0 * 20.0);
        let hs = l.headers(Rect::from_min_max(Pos2::new(0.0, 100.0), Pos2::new(1.0, 140.0)), 400.0);
        assert_eq!(hs.iter().map(|h| h.0).collect::<Vec<_>>(), vec![1, 2]);
        // 只看到 C 的項目
        assert_eq!(l.range(Rect::from_min_max(Pos2::new(0.0, 150.0), Pos2::new(1.0, 300.0))), 3..5);
        // 跨 A 尾和 C 頭
        assert_eq!(l.range(Rect::from_min_max(Pos2::new(0.0, 75.0), Pos2::new(1.0, 170.0))), 2..4);
        // 只看到標題（沒有項目）
        assert_eq!(l.range(Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 25.0))), 0..0);
    }

    #[test]
    fn grouped_grid() {
        let gs = [g("A", 0, 5, false), g("B", 5, 3, false)];
        let l = Layout::new(4, 100.0, 100.0, false, 8, &gs, 30.0);
        // A：2 行（4+1），B 從 30+200+6=236 開始
        assert_eq!(l.item_rect(4).min, Pos2::new(0.0, 130.0));
        assert_eq!(l.item_rect(5).min, Pos2::new(0.0, 266.0));
        assert_eq!(l.item_rect(7).min, Pos2::new(200.0, 266.0));
        assert_eq!(l.range(Rect::from_min_max(Pos2::new(0.0, 240.0), Pos2::new(1.0, 300.0))), 5..8);
    }

    #[test]
    fn list_view_ignores_groups() {
        let gs = [g("A", 0, 5, false)];
        let l = Layout::new(10, 260.0, 28.0, true, 25, &gs, 30.0);
        assert!(!l.grouped());
        assert_eq!(l.item_rect(12).min, Pos2::new(260.0, 56.0));
    }
}
