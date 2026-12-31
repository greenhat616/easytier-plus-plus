//! Windows 11 Fluent Design palette, color utilities, and RichEdit/GDI helpers.
use std::mem::size_of;
use windows_sys::Win32::Graphics::Gdi::*;

/// Convert 8-bit RGB channels into a Win32 `COLORREF` (`0x00BBGGRR`).
pub(super) const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

fn split_rgb(color: u32) -> (u8, u8, u8) {
    (
        (color & 0xff) as u8,
        ((color >> 8) & 0xff) as u8,
        ((color >> 16) & 0xff) as u8,
    )
}

/// Linearly blend `fg` over `bg` by `alpha` (0..=255).
pub(super) fn blend(bg: u32, fg: u32, alpha: u8) -> u32 {
    let (br, bgc, bb) = split_rgb(bg);
    let (fr, fgc, fb) = split_rgb(fg);
    let a = u32::from(alpha);
    let inv = 255 - a;
    rgb(
        ((u32::from(br) * inv + u32::from(fr) * a) / 255) as u8,
        ((u32::from(bgc) * inv + u32::from(fgc) * a) / 255) as u8,
        ((u32::from(bb) * inv + u32::from(fb) * a) / 255) as u8,
    )
}

/// Pick white or dark ink on top of an accent fill based on perceived luminance.
pub(super) fn contrast_ink(bg: u32) -> u32 {
    let (r, g, b) = split_rgb(bg);
    let luma = (u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000;
    if luma >= 135 {
        rgb(0x12, 0x12, 0x18)
    } else {
        rgb(0xff, 0xff, 0xff)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ThemeMode {
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Palette {
    pub dark: bool,
    pub high_contrast: bool,
    pub bg: u32,
    pub card: u32,
    pub card_alt: u32,
    pub border: u32,
    pub fg: u32,
    pub fg2: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent_hover: u32,
    pub accent_pressed: u32,
    pub accent_fg: u32,
    pub accent_soft: u32,
    pub accent_ink: u32,
    pub btn_bg: u32,
    pub btn_hover: u32,
    pub btn_pressed: u32,
    pub btn_border: u32,
    pub btn_fg: u32,
    pub err_bg: u32,
    pub err_border: u32,
    pub err_fg: u32,
    pub err_badge: u32,
    pub ok_bg: u32,
    pub ok_border: u32,
    pub ok_fg: u32,
    pub ok_badge: u32,
    pub warn_bg: u32,
    pub warn_border: u32,
    pub warn_fg: u32,
    pub log_bg: u32,
    pub log_border: u32,
    pub log_fg: u32,
    pub log_dim: u32,
    pub log_err: u32,
    pub log_err_bg: u32,
    pub log_ok: u32,
    pub track: u32,
    pub foot: u32,
    pub focus: u32,
}

impl Palette {
    pub(super) fn resolve(
        dark: bool,
        high_contrast: bool,
        brand_light: u32,
        brand_dark: u32,
    ) -> Self {
        if high_contrast {
            // SAFETY: GetSysColor is a pure system metric lookup.
            let (win, text, hi, hi_text, gray, btn) = unsafe {
                (
                    GetSysColor(COLOR_WINDOW),
                    GetSysColor(COLOR_WINDOWTEXT),
                    GetSysColor(COLOR_HIGHLIGHT),
                    GetSysColor(COLOR_HIGHLIGHTTEXT),
                    GetSysColor(COLOR_GRAYTEXT),
                    GetSysColor(COLOR_BTNFACE),
                )
            };
            return Self {
                dark: false,
                high_contrast: true,
                bg: win,
                card: win,
                card_alt: btn,
                border: text,
                fg: text,
                fg2: text,
                muted: gray,
                accent: hi,
                accent_hover: hi,
                accent_pressed: hi,
                accent_fg: hi_text,
                accent_soft: btn,
                accent_ink: hi,
                btn_bg: btn,
                btn_hover: hi,
                btn_pressed: hi,
                btn_border: text,
                btn_fg: text,
                err_bg: win,
                err_border: text,
                err_fg: text,
                err_badge: hi,
                ok_bg: win,
                ok_border: text,
                ok_fg: text,
                ok_badge: hi,
                warn_bg: win,
                warn_border: text,
                warn_fg: text,
                log_bg: win,
                log_border: text,
                log_fg: text,
                log_dim: gray,
                log_err: hi,
                log_err_bg: win,
                log_ok: text,
                track: btn,
                foot: win,
                focus: hi,
            };
        }

        if dark {
            let accent = if brand_dark != 0 {
                brand_dark
            } else {
                rgb(0x8f, 0x7d, 0xf7)
            };
            let bg = rgb(0x1e, 0x1f, 0x26);
            Self {
                dark: true,
                high_contrast: false,
                bg,
                card: rgb(0x29, 0x2a, 0x34),
                card_alt: rgb(0x23, 0x24, 0x2d),
                border: rgb(0x3a, 0x3c, 0x4a),
                fg: rgb(0xf3, 0xf3, 0xf7),
                fg2: rgb(0xb9, 0xba, 0xc6),
                muted: rgb(0x8a, 0x8c, 0x9b),
                accent,
                accent_hover: blend(accent, rgb(0xff, 0xff, 0xff), 28),
                accent_pressed: blend(accent, rgb(0x00, 0x00, 0x00), 32),
                accent_fg: contrast_ink(accent),
                accent_soft: blend(bg, accent, 46),
                accent_ink: blend(accent, rgb(0xff, 0xff, 0xff), 110),
                btn_bg: rgb(0x32, 0x33, 0x3f),
                btn_hover: rgb(0x3c, 0x3d, 0x4b),
                btn_pressed: rgb(0x29, 0x2a, 0x35),
                btn_border: rgb(0x47, 0x49, 0x58),
                btn_fg: rgb(0xf3, 0xf3, 0xf7),
                err_bg: rgb(0x33, 0x21, 0x25),
                err_border: rgb(0x78, 0x3c, 0x40),
                err_fg: rgb(0xff, 0x8e, 0x84),
                err_badge: rgb(0xd4, 0x47, 0x3b),
                ok_bg: rgb(0x1b, 0x2f, 0x26),
                ok_border: rgb(0x2e, 0x64, 0x49),
                ok_fg: rgb(0x6e, 0xe7, 0xa8),
                ok_badge: rgb(0x2f, 0x9e, 0x64),
                warn_bg: rgb(0x32, 0x29, 0x1b),
                warn_border: rgb(0x74, 0x58, 0x28),
                warn_fg: rgb(0xf5, 0xc3, 0x6a),
                log_bg: rgb(0x14, 0x15, 0x1a),
                log_border: rgb(0x31, 0x33, 0x40),
                log_fg: rgb(0xd6, 0xda, 0xe3),
                log_dim: rgb(0x83, 0x8a, 0x9c),
                log_err: rgb(0xff, 0x83, 0x79),
                log_err_bg: rgb(0x35, 0x1e, 0x22),
                log_ok: rgb(0x6e, 0xe7, 0xa8),
                track: rgb(0x35, 0x37, 0x45),
                foot: rgb(0x17, 0x18, 0x1e),
                focus: blend(accent, rgb(0xff, 0xff, 0xff), 90),
            }
        } else {
            let accent = if brand_light != 0 {
                brand_light
            } else {
                rgb(0x5b, 0x46, 0xb8)
            };
            let bg = rgb(0xf3, 0xf4, 0xf8);
            Self {
                dark: false,
                high_contrast: false,
                bg,
                card: rgb(0xff, 0xff, 0xff),
                card_alt: rgb(0xf7, 0xf8, 0xfb),
                border: rgb(0xdc, 0xdd, 0xe5),
                fg: rgb(0x1a, 0x1a, 0x1f),
                fg2: rgb(0x52, 0x52, 0x5c),
                muted: rgb(0x76, 0x76, 0x82),
                accent,
                accent_hover: blend(accent, rgb(0x00, 0x00, 0x00), 26),
                accent_pressed: blend(accent, rgb(0x00, 0x00, 0x00), 52),
                accent_fg: contrast_ink(accent),
                accent_soft: blend(rgb(0xff, 0xff, 0xff), accent, 32),
                accent_ink: blend(accent, rgb(0x00, 0x00, 0x00), 34),
                btn_bg: rgb(0xff, 0xff, 0xff),
                btn_hover: rgb(0xf4, 0xf5, 0xf9),
                btn_pressed: rgb(0xe9, 0xeb, 0xf2),
                btn_border: rgb(0xd1, 0xd4, 0xde),
                btn_fg: rgb(0x1a, 0x1a, 0x1f),
                err_bg: rgb(0xfd, 0xf2, 0xf2),
                err_border: rgb(0xf2, 0xb8, 0xb5),
                err_fg: rgb(0xb4, 0x23, 0x18),
                err_badge: rgb(0xd4, 0x47, 0x3b),
                ok_bg: rgb(0xee, 0xfa, 0xf3),
                ok_border: rgb(0xa6, 0xe3, 0xc0),
                ok_fg: rgb(0x16, 0x79, 0x4b),
                ok_badge: rgb(0x2f, 0x9e, 0x64),
                warn_bg: rgb(0xff, 0xf8, 0xeb),
                warn_border: rgb(0xf0, 0xc8, 0x78),
                warn_fg: rgb(0x9a, 0x5b, 0x00),
                log_bg: rgb(0xf8, 0xf9, 0xfc),
                log_border: rgb(0xd9, 0xdc, 0xe6),
                log_fg: rgb(0x24, 0x29, 0x2f),
                log_dim: rgb(0x6e, 0x77, 0x81),
                log_err: rgb(0xb4, 0x23, 0x18),
                log_err_bg: rgb(0xfb, 0xe5, 0xe4),
                log_ok: rgb(0x16, 0x79, 0x4b),
                track: rgb(0xe1, 0xe3, 0xec),
                foot: rgb(0xec, 0xee, 0xf4),
                focus: accent,
            }
        }
    }
}

/// Exact Win32 `CHARFORMAT2W` layout (116 bytes) for `EM_SETCHARFORMAT` (`WM_USER + 68`).
#[repr(C)]
pub(super) struct CharFormat2W {
    pub cb_size: u32,
    pub dw_mask: u32,
    pub dw_effects: u32,
    pub y_height: i32,
    pub y_offset: i32,
    pub cr_text_color: u32,
    pub b_char_set: u8,
    pub b_pitch_and_family: u8,
    pub sz_face_name: [u16; 32],
    pub w_weight: u16,
    pub s_spacing: i16,
    pub cr_back_color: u32,
    pub lcid: u32,
    pub dw_reserved: u32,
    pub s_style: i16,
    pub w_kerning: u16,
    pub b_underline_type: u8,
    pub b_animation: u8,
    pub b_rev_author: u8,
    pub b_underline_color: u8,
}

impl CharFormat2W {
    pub(super) fn new(color: u32, bg: Option<u32>, bold: bool) -> Self {
        const CFM_BOLD: u32 = 0x0000_0001;
        const CFM_COLOR: u32 = 0x4000_0000;
        const CFM_BACKCOLOR: u32 = 0x0400_0000;
        const CFE_BOLD: u32 = 0x0000_0001;

        let mut mask = CFM_COLOR | CFM_BOLD;
        let mut back = 0;
        if let Some(b) = bg {
            mask |= CFM_BACKCOLOR;
            back = b;
        }
        Self {
            cb_size: size_of::<Self>() as u32,
            dw_mask: mask,
            dw_effects: if bold { CFE_BOLD } else { 0 },
            y_height: 0,
            y_offset: 0,
            cr_text_color: color,
            b_char_set: 0,
            b_pitch_and_family: 0,
            sz_face_name: [0; 32],
            w_weight: 0,
            s_spacing: 0,
            cr_back_color: back,
            lcid: 0,
            dw_reserved: 0,
            s_style: 0,
            w_kerning: 0,
            b_underline_type: 0,
            b_animation: 0,
            b_rev_author: 0,
            b_underline_color: 0,
        }
    }
}

/// Draw a filled rounded rectangle with optional 1px border.
///
/// # Safety
/// `hdc` must be a valid GDI device context.
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn fill_round_rect(
    hdc: HDC,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    radius: i32,
    fill: u32,
    border: Option<u32>,
) {
    unsafe {
        let brush = CreateSolidBrush(fill);
        let pen = match border {
            Some(color) => CreatePen(PS_SOLID, 1, color),
            None => CreatePen(PS_NULL, 0, 0),
        };
        let old_brush = SelectObject(hdc, brush);
        let old_pen = SelectObject(hdc, pen);
        RoundRect(hdc, left, top, right, bottom, radius * 2, radius * 2);
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        DeleteObject(brush);
        DeleteObject(pen);
    }
}

/// Draw a 1px horizontal hairline.
///
/// # Safety
/// `hdc` must be a valid GDI device context.
pub(super) unsafe fn draw_hline(hdc: HDC, x1: i32, x2: i32, y: i32, color: u32) {
    unsafe {
        let pen = CreatePen(PS_SOLID, 1, color);
        let old = SelectObject(hdc, pen);
        MoveToEx(hdc, x1, y, std::ptr::null_mut());
        LineTo(hdc, x2, y);
        SelectObject(hdc, old);
        DeleteObject(pen);
    }
}

/// Draw a crisp 4-quadrant Windows UAC shield icon inside `(x, y, size, size)`.
///
/// # Safety
/// `hdc` must be a valid GDI device context.
pub(super) unsafe fn draw_uac_shield(hdc: HDC, x: i32, y: i32, size: i32, dark_on_light: bool) {
    let w = size.max(10);
    let h = (w * 11 / 10).max(11);
    let cx = x + w / 2;
    let cy = y + h / 2;
    let blue = if dark_on_light {
        rgb(0x02, 0x84, 0xc7)
    } else {
        rgb(0x38, 0xbd, 0xf8)
    };
    let yellow = if dark_on_light {
        rgb(0xea, 0xb3, 0x08)
    } else {
        rgb(0xfa, 0xcc, 0x15)
    };
    let outline = if dark_on_light {
        rgb(0x1e, 0x29, 0x3b)
    } else {
        rgb(0xff, 0xff, 0xff)
    };
    let top_side = y + h * 2 / 9;
    let bot_side = y + h * 6 / 10;
    let q_tl = [
        windows_sys::Win32::Foundation::POINT { x: cx, y },
        windows_sys::Win32::Foundation::POINT { x, y: top_side },
        windows_sys::Win32::Foundation::POINT { x, y: cy },
        windows_sys::Win32::Foundation::POINT { x: cx, y: cy },
    ];
    let q_tr = [
        windows_sys::Win32::Foundation::POINT { x: cx, y },
        windows_sys::Win32::Foundation::POINT {
            x: x + w,
            y: top_side,
        },
        windows_sys::Win32::Foundation::POINT { x: x + w, y: cy },
        windows_sys::Win32::Foundation::POINT { x: cx, y: cy },
    ];
    let q_bl = [
        windows_sys::Win32::Foundation::POINT { x, y: cy },
        windows_sys::Win32::Foundation::POINT { x, y: bot_side },
        windows_sys::Win32::Foundation::POINT { x: cx, y: y + h },
        windows_sys::Win32::Foundation::POINT { x: cx, y: cy },
    ];
    let q_br = [
        windows_sys::Win32::Foundation::POINT { x: cx, y: cy },
        windows_sys::Win32::Foundation::POINT { x: x + w, y: cy },
        windows_sys::Win32::Foundation::POINT {
            x: x + w,
            y: bot_side,
        },
        windows_sys::Win32::Foundation::POINT { x: cx, y: y + h },
    ];
    let border = [
        windows_sys::Win32::Foundation::POINT { x: cx, y },
        windows_sys::Win32::Foundation::POINT {
            x: x + w,
            y: top_side,
        },
        windows_sys::Win32::Foundation::POINT {
            x: x + w,
            y: bot_side,
        },
        windows_sys::Win32::Foundation::POINT { x: cx, y: y + h },
        windows_sys::Win32::Foundation::POINT { x, y: bot_side },
        windows_sys::Win32::Foundation::POINT { x, y: top_side },
        windows_sys::Win32::Foundation::POINT { x: cx, y },
    ];
    unsafe {
        let null_pen = CreatePen(PS_NULL, 0, 0);
        let old_pen = SelectObject(hdc, null_pen);
        let blue_b = CreateSolidBrush(blue);
        let yellow_b = CreateSolidBrush(yellow);
        let old_b = SelectObject(hdc, blue_b);
        Polygon(hdc, q_tl.as_ptr(), q_tl.len() as i32);
        Polygon(hdc, q_br.as_ptr(), q_br.len() as i32);
        SelectObject(hdc, yellow_b);
        Polygon(hdc, q_tr.as_ptr(), q_tr.len() as i32);
        Polygon(hdc, q_bl.as_ptr(), q_bl.len() as i32);
        let out_pen = CreatePen(PS_SOLID, 1, outline);
        SelectObject(hdc, out_pen);
        Polyline(hdc, border.as_ptr(), border.len() as i32);
        SelectObject(hdc, old_b);
        SelectObject(hdc, old_pen);
        DeleteObject(blue_b);
        DeleteObject(yellow_b);
        DeleteObject(null_pen);
        DeleteObject(out_pen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charformat2w_matches_win32_abi_size() {
        // Win32 CHARFORMAT2W must be 116 bytes; passing 92 causes EM_SETCHARFORMAT to be ignored.
        assert_eq!(size_of::<CharFormat2W>(), 116);
        let cf = CharFormat2W::new(rgb(0xd6, 0xda, 0xe3), Some(rgb(0x35, 0x1e, 0x22)), true);
        assert_eq!(cf.cb_size, 116);
        assert_eq!(cf.cr_text_color, rgb(0xd6, 0xda, 0xe3));
        assert_eq!(cf.cr_back_color, rgb(0x35, 0x1e, 0x22));
    }

    #[test]
    fn dark_palette_log_text_has_high_contrast_against_log_bg() {
        let p = Palette::resolve(true, false, 0xB8465B, 0xF77D8F);
        assert_ne!(p.log_fg, 0);
        let (fr, fg, fb) = split_rgb(p.log_fg);
        let (br, bg, bb) = split_rgb(p.log_bg);
        let fg_luma = (u32::from(fr) * 299 + u32::from(fg) * 587 + u32::from(fb) * 114) / 1000;
        let bg_luma = (u32::from(br) * 299 + u32::from(bg) * 587 + u32::from(bb) * 114) / 1000;
        assert!(
            fg_luma > bg_luma + 150,
            "dark log text must be high contrast: fg_luma={fg_luma}, bg_luma={bg_luma}"
        );
    }

    #[test]
    fn light_and_dark_brand_accent_roundtrip() {
        let light = Palette::resolve(false, false, 0xB8465B, 0xF77D8F);
        let dark = Palette::resolve(true, false, 0xB8465B, 0xF77D8F);
        assert_eq!(light.accent, rgb(0x5b, 0x46, 0xb8));
        assert_eq!(dark.accent, rgb(0x8f, 0x7d, 0xf7));
        assert_eq!(light.accent_fg, rgb(0xff, 0xff, 0xff));
        assert_eq!(dark.accent_fg, rgb(0x12, 0x12, 0x18));
    }
}
