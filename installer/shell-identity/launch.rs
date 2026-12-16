//! Keep the real Button/BS_AUTOCHECKBOX (including the label, keyboard,
//! accessibility and BM_* state). Only its pixels belong to the installer.
use super::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;

pub(super) fn draw(ui: &Ui, item: &NMCUSTOMDRAW) -> LRESULT {
    let c = ui.colors.borrow();
    // In contrast themes Windows owns every state, including disabled/focus.
    if item.dwDrawStage != CDDS_PREPAINT || c.contrast {
        return CDRF_DODEFAULT as _;
    }
    let h = item.hdr.hwndFrom;
    let dc = item.hdc;
    let px = |n| dip(n, ui.dpi.get());
    let bounds = client(h);
    let side = px(18);
    let top = (bounds.bottom - side) / 2;
    unsafe {
        let checked = SendMessageW(h, BM_GETCHECK, 0, 0) as usize == BST_CHECKED;
        let disabled = IsWindowEnabled(h) == 0;
        let state = SendMessageW(h, BM_GETSTATE, 0, 0) as u32;
        let down = state & BST_PUSHED != 0;
        let hot = state & BST_HOT != 0 || item.uItemState & CDIS_HOT != 0;
        let (edge, face) = match (disabled, checked) {
            (true, true) => (c.edge, c.edge),
            (true, false) => (c.edge, c.footer),
            (false, true) => {
                let fill = if down || hot { c.press } else { c.action };
                (fill, fill)
            }
            (false, false) => (
                if down || hot { c.ink } else { c.edge },
                if down { c.rule } else { c.paper },
            ),
        };
        let saved = SaveDC(dc);
        if saved == 0 {
            return CDRF_DODEFAULT as _;
        }
        FillRect(dc, &bounds, c.footer_brush);
        if !glyph(
            dc,
            top,
            side,
            edge,
            face,
            checked.then_some(c.action_ink),
            c.footer,
        ) {
            RestoreDC(dc, saved);
            return CDRF_DODEFAULT as _;
        }
        SelectObject(dc, ui.fonts.borrow().normal);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, if disabled { c.quiet } else { c.ink });
        let mut label = [0u16; 96];
        let len = GetWindowTextW(h, label.as_mut_ptr(), label.len() as i32);
        let mut text = RECT {
            left: px(26),
            right: bounds.right - px(3),
            ..bounds
        };
        let flags = DT_NOPREFIX | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
        DrawTextW(dc, label.as_mut_ptr(), len, &mut text, flags);
        if !disabled
            && GetFocus() == h
            && (SendMessageW(h, WM_QUERYUISTATE, 0, 0) as u32 & UISF_HIDEFOCUS) == 0
        {
            let mut measure = text;
            DrawTextW(
                dc,
                label.as_mut_ptr(),
                len,
                &mut measure,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
            let ring = RECT {
                left: text.left - px(3),
                top: top - px(3),
                right: measure.right.min(text.right) + px(3),
                bottom: top + side + px(3),
            };
            SetBkColor(dc, c.footer);
            DrawFocusRect(dc, &ring);
        }
        RestoreDC(dc, saved);
    }
    CDRF_SKIPDEFAULT as _
}

// Supersample only the small mark. Keep the label at the monitor's native
// resolution, using the same Segoe UI font as the adjacent buttons.
fn glyph(
    dc: HDC,
    y: i32,
    side: i32,
    edge: COLORREF,
    face: COLORREF,
    tick: Option<COLORREF>,
    footer: COLORREF,
) -> bool {
    unsafe {
        let n = 4 * side;
        let mem = CreateCompatibleDC(dc);
        if mem.is_null() {
            return false;
        }
        let bmp = CreateCompatibleBitmap(dc, n, n);
        if bmp.is_null() {
            DeleteDC(mem);
            return false;
        }
        let old = SelectObject(mem, bmp);
        let unit = |v| (n * v + 9) / 18;
        fill(
            mem,
            &RECT {
                left: 0,
                top: 0,
                right: n,
                bottom: n,
            },
            footer,
        );
        let pen = SelectObject(mem, GetStockObject(NULL_PEN));
        for (inset, color) in [(0, edge), (unit(1), face)] {
            let brush = CreateSolidBrush(color);
            let prev = SelectObject(mem, brush);
            let diameter = unit(8) - 2 * inset;
            RoundRect(mem, inset, inset, n - inset, n - inset, diameter, diameter);
            SelectObject(mem, prev);
            DeleteObject(brush);
        }
        if let Some(color) = tick {
            let check = CreatePen(PS_SOLID, unit(2), color);
            SelectObject(mem, check);
            let points = [(4, 9), (8, 13), (14, 6)].map(|(x, y)| POINT {
                x: unit(x),
                y: unit(y),
            });
            Polyline(mem, points.as_ptr(), points.len() as i32);
            SelectObject(mem, pen);
            DeleteObject(check);
        }
        SetStretchBltMode(dc, HALFTONE);
        SetBrushOrgEx(dc, 0, 0, null_mut());
        let ok = StretchBlt(dc, 0, y, side, side, mem, 0, 0, n, n, SRCCOPY) != 0;
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ok
    }
}
