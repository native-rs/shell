//! Geometry for the optional dock. Work-area coordinates are supplied by Windows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Layout {
    pub rect: [i32; 4], // left, top, width, height in physical pixels
    pub dpi: u32,
    pub capacity: usize,
    pub visible: usize,
    pub page: usize,
    pub pages: usize,
    pub tile: i32,
    pub mark_width: i32,
}
impl Layout {
    pub fn new(work: [i32; 4], dpi: u32, tasks: usize, page: usize) -> Option<Self> {
        Self::with_mark(work, dpi, tasks, page, false)
    }
    pub fn with_mark(
        work: [i32; 4],
        dpi: u32,
        tasks: usize,
        page: usize,
        session: bool,
    ) -> Option<Self> {
        let [left, top, right, bottom] = work;
        let width = right.checked_sub(left)?;
        let height = bottom.checked_sub(top)?;
        let dpi = dpi.clamp(48, 768);
        let px = |dip: i32| (dip * dpi as i32 + 48) / 96;
        // The combined preview must have space for a usable Start menu too.
        if session && (width < px(320) || height < px(260 + 58)) {
            return None;
        }
        let gap = px(8);
        let pad = px(4);
        let edge = px(30);
        let bar_height = px(42);
        let mark_width = if session { px(38) } else { 0 };
        let room = width.checked_sub(2 * gap + 2 * pad + mark_width)?;
        if room < px(94) + edge || height < bar_height + 2 * gap {
            return None;
        }
        let max_tiles = 5;
        let simple = ((room - edge) / px(94)).clamp(1, max_tiles) as usize;
        let overflow = tasks > simple;
        // Reserve room for two actual paging controls before choosing the page size.
        let controls = if overflow { 3 * edge } else { edge };
        let available = room - controls;
        if available < px(94) {
            return None;
        }
        let capacity = (available / px(94)).clamp(1, max_tiles) as usize;
        let pages = tasks.div_ceil(capacity).max(1);
        let page = page.min(pages - 1);
        let visible = tasks.saturating_sub(page * capacity).min(capacity);
        let content = visible.max(1) as i32;
        // Keep width steady as the user flips to a last page with fewer windows.
        let width_slots = if overflow { capacity as i32 } else { content };
        let tile = px(142).min(available / width_slots);
        let bar_width = mark_width + width_slots * tile + controls + 2 * pad;
        Some(Self {
            rect: [
                left + (width - bar_width) / 2,
                bottom - gap - bar_height,
                bar_width,
                bar_height,
            ],
            dpi,
            capacity,
            visible,
            page,
            pages,
            tile,
            mark_width,
        })
    }

    pub fn px(self, dip: i32) -> i32 {
        (dip * self.dpi as i32 + 48) / 96
    }

    pub fn mark(self) -> [i32; 4] {
        let pad = self.px(4);
        [pad, pad, self.mark_width, self.rect[3] - 2 * pad]
    }

    pub fn task(self, slot: usize) -> [i32; 4] {
        let pad = self.px(4);
        [
            pad + self.mark_width + self.tile * slot as i32,
            pad,
            self.tile,
            self.rect[3] - 2 * pad,
        ]
    }

    pub fn control(self, slot: usize) -> [i32; 4] {
        let pad = self.px(4);
        let edge = self.px(30);
        [
            self.rect[2] - pad - edge * (3 - slot as i32),
            pad,
            edge,
            self.rect[3] - 2 * pad,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_row_centers_above_the_untouched_os_work_boundary_across_dpi() {
        for dpi in [96, 120, 144, 192, 240] {
            let [left, top, right, bottom] = [-1440, -100, 0, 900];
            let l = Layout::new([left, top, right, bottom], dpi, 4, 0).unwrap();
            let [x, y, w, h] = l.rect;
            assert_eq!(h, l.px(42));
            assert_eq!(y + h + l.px(8), bottom);
            assert!((x * 2 + w - left - right).abs() <= 1);
            assert!(x > left && x + w < right && y > top);
        }
    }

    #[test]
    fn no_dead_space_for_one_task_and_page_width_does_not_jump() {
        let work = [0, 0, 1200, 800];
        let one = Layout::new(work, 96, 1, 0).unwrap();
        let first = Layout::new(work, 96, 7, 0).unwrap();
        let last = Layout::new(work, 96, 7, 8).unwrap();
        assert_eq!(first.rect, last.rect);
        assert!(one.rect[2] < first.rect[2]);
        assert_eq!(
            (first.visible, first.pages, last.visible, last.page),
            (5, 2, 2, 1)
        );
        assert!(first.task(4)[0] + first.tile <= first.control(0)[0]);
    }

    #[test]
    fn reserve_the_mark_on_every_page_without_affecting_the_old_mode() {
        for dpi in [96, 120, 144, 192, 240] {
            for width in [320, 480, 640, 1024, 1440, 1920, 3840] {
                for tasks in [0, 1, 3, 5, 6, 40, 128] {
                    let work = [-width, -20, 0, 900];
                    let Some(first) = Layout::with_mark(work, dpi, tasks, 0, true) else {
                        continue;
                    };
                    let last = Layout::with_mark(work, dpi, tasks, usize::MAX, true).unwrap();
                    let legacy = Layout::new(work, dpi, tasks, 0).unwrap();
                    assert_eq!(legacy.mark_width, 0);
                    assert_eq!(first.rect, last.rect);
                    for l in [first, last] {
                        assert_eq!(l.mark_width, l.px(38));
                        assert!((l.rect[0] * 2 + l.rect[2] + width).abs() <= 1);
                        let mark = l.mark();
                        assert!(mark[0] + mark[2] <= l.task(0)[0]);
                        let last_tile = l.task(l.visible.saturating_sub(1));
                        assert!(
                            last_tile[0] + last_tile[2]
                                <= l.control(if l.pages > 1 { 0 } else { 2 })[0]
                        );
                        assert_eq!(
                            l.page * l.capacity + l.visible,
                            if l.page + 1 == l.pages {
                                tasks
                            } else {
                                l.capacity
                            }
                        );
                    }
                }
            }
        }
        assert!(Layout::with_mark([0, 0, 180, 90], 96, 1, 0, true).is_none());
    }

    #[test]
    fn unusable_session_is_not_a_ready_bar() {
        for scale in [1, 2, 3] {
            for (w, h) in [(319, 400), (500, 317), (320, 318)] {
                let area = [0, 0, w * scale, h * scale];
                let dpi = (96 * scale) as u32;
                assert_eq!(
                    Layout::with_mark(area, dpi, 1, 0, true).is_some(),
                    w >= 320 && h >= 318,
                );
                assert!(Layout::new(area, dpi, 1, 0).is_some());
            }
        }
    }

    #[test]
    fn respects_a_small_screen_and_never_reserves_any_area() {
        let fit = Layout::new([0, 0, 570, 360], 144, 40, 0).unwrap();
        assert_eq!(fit.visible, fit.capacity);
        assert_eq!(fit.pages, 40_usize.div_ceil(fit.capacity));
        assert!(fit.rect[0] >= 0 && fit.rect[0] + fit.rect[2] <= 570);
        assert!(Layout::new([0, 0, 120, 58], 96, 1, 0).is_none());
    }
}
