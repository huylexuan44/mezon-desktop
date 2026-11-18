use std::ops::Range;

use mezon_pdf::PdfPageSize;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PageAnchor {
    page: usize,
    fraction: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Viewport {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) width: f32,
    pub(super) height: f32,
}

pub(super) struct PageLayout {
    pages: Vec<PdfPageSize>,
    page_width: f32,
    padding: f32,
    gap: f32,
    tops: Vec<f32>,
    content_height: f32,
}

fn page_aspect(page: &PdfPageSize) -> f32 {
    page.height.max(1.0) / page.width.max(1.0)
}

impl PageLayout {
    pub(super) fn new(pages: Vec<PdfPageSize>, page_width: f32, padding: f32, gap: f32) -> Self {
        let mut layout = Self {
            pages,
            page_width: 0.0,
            padding,
            gap,
            tops: Vec::new(),
            content_height: 0.0,
        };
        layout.set_page_width(page_width);
        layout
    }

    pub(super) fn set_page_width(&mut self, page_width: f32) {
        self.page_width = page_width.max(1.0);
        self.tops.clear();
        let mut y = self.padding;
        for index in 0..self.pages.len() {
            if index > 0 {
                y += self.gap;
            }
            self.tops.push(y);
            y += self.page_height(index);
        }
        self.content_height = y + self.padding;
    }

    pub(super) fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub(super) fn page_size(&self, index: usize) -> Option<&PdfPageSize> {
        self.pages.get(index)
    }

    pub(super) fn page_width(&self) -> f32 {
        self.page_width
    }

    pub(super) fn padding(&self) -> f32 {
        self.padding
    }

    pub(super) fn gap(&self) -> f32 {
        self.gap
    }

    pub(super) fn page_height(&self, index: usize) -> f32 {
        self.pages
            .get(index)
            .map_or(0.0, |page| (self.page_width * page_aspect(page)).max(1.0))
    }

    pub(super) fn page_top(&self, index: usize) -> f32 {
        self.tops
            .get(index)
            .copied()
            .unwrap_or(self.content_height - self.padding)
    }

    pub(super) fn content_width(&self) -> f32 {
        self.page_width + self.padding * 2.0
    }

    pub(super) fn content_height(&self) -> f32 {
        self.content_height
    }

    pub(super) fn max_scroll_top(&self, viewport_height: f32) -> f32 {
        (self.content_height - viewport_height.max(0.0)).max(0.0)
    }

    pub(super) fn clamp_scroll_top(&self, scroll_top: f32, viewport_height: f32) -> f32 {
        scroll_top.clamp(0.0, self.max_scroll_top(viewport_height))
    }

    pub(super) fn clamp_view(&self, view: Viewport) -> Viewport {
        let max_left = (self.content_width() - view.width.max(0.0)).max(0.0);
        Viewport {
            left: view.left.clamp(0.0, max_left),
            top: self.clamp_scroll_top(view.top, view.height),
            ..view
        }
    }

    pub(super) fn page_at(&self, y: f32) -> usize {
        self.tops
            .partition_point(|top| *top <= y)
            .saturating_sub(1)
            .min(self.page_count().saturating_sub(1))
    }

    pub(super) fn visible_range(&self, scroll_top: f32, viewport_height: f32) -> Range<usize> {
        let count = self.page_count();
        if count == 0 {
            return 0..0;
        }
        let mut start = self.page_at(scroll_top);
        if start + 1 < count && scroll_top >= self.page_top(start) + self.page_height(start) {
            start += 1;
        }
        let bottom = scroll_top + viewport_height.max(0.0);
        let end = self
            .tops
            .partition_point(|top| *top < bottom)
            .max(start + 1);
        start..end.min(count)
    }

    pub(super) fn current_page(&self, scroll_top: f32, viewport_height: f32) -> usize {
        let count = self.page_count();
        if count == 0 || scroll_top <= 0.0 {
            return 0;
        }
        let max = self.max_scroll_top(viewport_height);
        if max > 0.0 && scroll_top >= max - SCROLL_END_TOLERANCE {
            return count - 1;
        }
        self.page_at(scroll_top + viewport_height.max(0.0) / 2.0)
    }

    pub(super) fn scroll_top_for_page(&self, index: usize) -> f32 {
        let index = index.min(self.page_count().saturating_sub(1));
        (self.page_top(index) - self.padding).max(0.0)
    }

    fn anchor_at(&self, scroll_top: f32) -> PageAnchor {
        let page = self.page_at(scroll_top);
        let height = self.page_height(page).max(1.0);
        let fraction = (scroll_top - self.page_top(page)) / height;
        PageAnchor { page, fraction }
    }

    fn scroll_top_for_anchor(&self, anchor: PageAnchor) -> f32 {
        let page = anchor.page.min(self.page_count().saturating_sub(1));
        (self.page_top(page) + anchor.fraction * self.page_height(page)).max(0.0)
    }

    pub(super) fn zoom(&mut self, page_width: f32, view: Viewport) -> Viewport {
        let view = self.clamp_view(view);
        let anchor = self.anchor_at(view.top);
        let previous_width = self.content_width().max(1.0);
        self.set_page_width(page_width);
        let center = (view.left + view.width / 2.0) * self.content_width() / previous_width;
        self.clamp_view(Viewport {
            left: center - view.width / 2.0,
            top: self.scroll_top_for_anchor(anchor),
            ..view
        })
    }
}

const SCROLL_END_TOLERANCE: f32 = 0.5;

#[cfg(test)]
pub(super) fn pages_with_aspects(aspects: &[f32]) -> Vec<PdfPageSize> {
    const WIDTH_PT: f32 = 100.0;
    aspects
        .iter()
        .map(|aspect| PdfPageSize {
            width: WIDTH_PT,
            height: WIDTH_PT * aspect,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PADDING: f32 = 16.0;
    const GAP: f32 = 16.0;

    fn layout_with(aspects: &[f32], page_width: f32) -> PageLayout {
        PageLayout::new(pages_with_aspects(aspects), page_width, PADDING, GAP)
    }

    fn letter_pages(count: usize) -> PageLayout {
        layout_with(&vec![1.25; count], 800.0)
    }

    fn view(top: f32, height: f32) -> Viewport {
        Viewport {
            left: 0.0,
            top,
            width: 1000.0,
            height,
        }
    }

    #[test]
    fn stacks_pages_with_padding_and_gap() {
        let layout = letter_pages(3);
        assert_eq!(layout.page_height(0), 1000.0);
        assert_eq!(layout.page_top(0), 16.0);
        assert_eq!(layout.page_top(1), 1032.0);
        assert_eq!(layout.page_top(2), 2048.0);
        assert_eq!(layout.content_height(), 3064.0);
        assert_eq!(layout.content_width(), 832.0);
    }

    #[test]
    fn mixed_page_sizes_keep_their_own_aspect() {
        let layout = layout_with(&[1.25, 0.5, 2.0], 400.0);
        assert_eq!(layout.page_height(0), 500.0);
        assert_eq!(layout.page_height(1), 200.0);
        assert_eq!(layout.page_height(2), 800.0);
        assert_eq!(layout.page_top(2), 16.0 + 500.0 + 16.0 + 200.0 + 16.0);
    }

    #[test]
    fn page_aspect_tolerates_degenerate_sizes() {
        let aspect = page_aspect(&PdfPageSize {
            width: 0.0,
            height: 0.0,
        });
        assert_eq!(aspect, 1.0);
    }

    #[test]
    fn page_at_maps_gaps_to_the_page_above() {
        let layout = letter_pages(3);
        assert_eq!(layout.page_at(0.0), 0);
        assert_eq!(layout.page_at(1020.0), 0);
        assert_eq!(layout.page_at(1032.0), 1);
        assert_eq!(layout.page_at(1_000_000.0), 2);
    }

    #[test]
    fn visible_range_covers_partially_visible_pages() {
        let layout = letter_pages(5);
        assert_eq!(layout.visible_range(0.0, 600.0), 0..1);
        assert_eq!(layout.visible_range(900.0, 600.0), 0..2);
        assert_eq!(layout.visible_range(1020.0, 600.0), 1..2);
        assert_eq!(layout.visible_range(0.0, 10_000.0), 0..5);
    }

    #[test]
    fn visible_range_is_never_empty_for_unknown_viewport() {
        let layout = letter_pages(3);
        assert_eq!(layout.visible_range(1500.0, 0.0), 1..2);
        assert_eq!(layout.visible_range(1_000_000.0, 600.0), 2..3);
    }

    #[test]
    fn current_page_follows_viewport_center() {
        let layout = letter_pages(4);
        assert_eq!(layout.current_page(0.0, 600.0), 0);
        assert_eq!(layout.current_page(500.0, 600.0), 0);
        assert_eq!(layout.current_page(800.0, 600.0), 1);
    }

    #[test]
    fn current_page_reaches_short_last_page_at_scroll_end() {
        let layout = layout_with(&[1.25, 1.25, 0.1], 800.0);
        let viewport = 900.0;
        let end = layout.max_scroll_top(viewport);
        assert_eq!(layout.current_page(end, viewport), 2);
        assert_eq!(layout.current_page(end - 50.0, viewport), 1);
    }

    #[test]
    fn content_shorter_than_viewport_stays_on_first_page() {
        let layout = letter_pages(2);
        assert_eq!(layout.max_scroll_top(10_000.0), 0.0);
        assert_eq!(layout.current_page(0.0, 10_000.0), 0);
        assert_eq!(layout.clamp_scroll_top(500.0, 10_000.0), 0.0);
    }

    #[test]
    fn clamp_view_pulls_overscroll_back_into_content() {
        let layout = letter_pages(3);
        let viewport = 600.0;
        let max_top = layout.max_scroll_top(viewport);
        let overscrolled = Viewport {
            left: 5_000.0,
            top: max_top + 800.0,
            width: 500.0,
            height: viewport,
        };
        let clamped = layout.clamp_view(overscrolled);
        assert_eq!(clamped.top, max_top);
        assert_eq!(clamped.left, layout.content_width() - 500.0);
        let underscrolled = layout.clamp_view(Viewport {
            left: -10.0,
            top: -10.0,
            ..overscrolled
        });
        assert_eq!((underscrolled.left, underscrolled.top), (0.0, 0.0));
    }

    #[test]
    fn scroll_top_for_page_aligns_page_under_padding() {
        let layout = letter_pages(3);
        assert_eq!(layout.scroll_top_for_page(0), 0.0);
        assert_eq!(layout.scroll_top_for_page(1), 1016.0);
        assert_eq!(
            layout.scroll_top_for_page(99),
            layout.scroll_top_for_page(2)
        );
    }

    #[test]
    fn navigating_to_page_makes_it_current() {
        let layout = letter_pages(6);
        let viewport = 700.0;
        for page in 0..layout.page_count() {
            let top = layout.clamp_scroll_top(layout.scroll_top_for_page(page), viewport);
            assert_eq!(layout.current_page(top, viewport), page);
        }
    }

    #[test]
    fn zoom_keeps_reading_position_through_anchor() {
        let mut layout = letter_pages(5);
        let top = layout.page_top(2) + 250.0;
        let zoomed = layout.zoom(1600.0, view(top, 600.0));
        assert_eq!(layout.page_at(zoomed.top), 2);
        assert_eq!(zoomed.top, layout.page_top(2) + 500.0);
    }

    #[test]
    fn zoom_starting_from_overscroll_uses_clamped_position() {
        let mut layout = letter_pages(5);
        let viewport = 600.0;
        let max_top = layout.max_scroll_top(viewport);
        let from_overscroll = layout.zoom(1600.0, view(max_top + 5_000.0, viewport));
        let mut reference = letter_pages(5);
        let from_end = reference.zoom(1600.0, view(max_top, viewport));
        assert_eq!(from_overscroll, from_end);
        assert!(from_end.top < layout.max_scroll_top(viewport));
    }

    #[test]
    fn zoom_in_changes_page_at_viewport_center() {
        let mut layout = letter_pages(6);
        let viewport = 700.0;
        let top = layout.page_top(2) + 0.8 * layout.page_height(2);
        assert_eq!(layout.current_page(top, viewport), 3);
        let zoomed = layout.zoom(1600.0, view(top, viewport));
        assert_eq!(layout.current_page(zoomed.top, viewport), 2);
    }

    #[test]
    fn zoom_keeps_horizontal_center() {
        let mut layout = letter_pages(2);
        let narrow = Viewport {
            left: 300.0,
            top: 0.0,
            width: 400.0,
            height: 600.0,
        };
        let zoomed = layout.zoom(1600.0, narrow);
        let center_before = (300.0 + 200.0) / 832.0;
        let center_after = (zoomed.left + 200.0) / layout.content_width();
        assert!((center_before - center_after).abs() < 1e-4);
    }

    #[test]
    fn empty_layout_is_safe() {
        let layout = PageLayout::new(Vec::new(), 800.0, PADDING, GAP);
        assert_eq!(layout.page_count(), 0);
        assert_eq!(layout.visible_range(0.0, 600.0), 0..0);
        assert_eq!(layout.current_page(100.0, 600.0), 0);
        assert_eq!(layout.scroll_top_for_page(3), 0.0);
    }
}
