//! GDI paints real static and button controls. The fonts and landscape are
//! embedded, so opening the window cannot depend on a network or installation.

use super::*;
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows_sys::Win32::Graphics::GdiPlus::*;
use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows_sys::Win32::UI::Controls::{ODS_DISABLED, ODS_FOCUS, ODS_SELECTED};
use windows_sys::Win32::UI::Shell::{IUnknown_AtomicRelease, SHCreateMemStream};

pub(super) unsafe fn contrast() -> bool {
    let mut info = HIGHCONTRASTW { cbSize: size_of::<HIGHCONTRASTW>() as u32, ..zeroed() };
    SystemParametersInfoW(SPI_GETHIGHCONTRAST, info.cbSize, (&mut info as *mut HIGHCONTRASTW).cast(), 0);
    info.dwFlags & HCF_HIGHCONTRASTON != 0
}

pub(super) unsafe fn caption(h: HWND, hc: bool) {
    let dark = i32::from(!LIGHT.get() && !hc);
    DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&dark as *const i32).cast(), 4);
}

pub(super) struct Palette {
    pub(super) bg: u32,
    pub(super) panel: u32,
    pub(super) line: u32,
    pub(super) ink: u32,
    pub(super) muted: u32,
    pub(super) steel: u32,
    pub(super) action: u32,
    pub(super) on_action: u32,
    pub(super) hot: u32,
    pub(super) ok: u32,
    pub(super) wait: u32,
    pub(super) error: u32,
}

pub(super) const fn rgb(hex: u32) -> u32 {
    hex.swap_bytes() >> 8
}

impl Palette {
    pub(super) unsafe fn get(hc: bool) -> Self {
        if hc {
            let bg = GetSysColor(COLOR_WINDOW);
            let ink = GetSysColor(COLOR_WINDOWTEXT);
            let action = GetSysColor(COLOR_HIGHLIGHT);
            Self {
                bg,
                panel: bg,
                line: ink,
                ink,
                muted: ink,
                steel: ink,
                action,
                on_action: GetSysColor(COLOR_HIGHLIGHTTEXT),
                hot: bg,
                ok: ink,
                wait: ink,
                error: ink,
            }
        } else if LIGHT.get() {
            Self {
                bg: rgb(0xF5F7F9),
                panel: rgb(0xFFFFFF),
                line: rgb(0x76808E),
                ink: rgb(0x10151C),
                muted: rgb(0x445468),
                steel: rgb(0x1F547A),
                action: rgb(0xB34409),
                on_action: rgb(0xFFFFFF),
                hot: rgb(0xDFECF6),
                ok: rgb(0x006848),
                wait: rgb(0x7F4A00),
                error: rgb(0xBC1936),
            }
        } else {
            Self {
                bg: rgb(0x050507),
                panel: rgb(0x0E141C),
                line: rgb(0x616F81),
                ink: rgb(0xF5F7F9),
                muted: rgb(0xB4C3D5),
                steel: rgb(0x74B8E8),
                action: rgb(0xF06E2B),
                on_action: rgb(0x050507),
                hot: rgb(0x183147),
                ok: rgb(0x3DDC97),
                wait: rgb(0xFFC247),
                error: rgb(0xFF6D80),
            }
        }
    }
}

fn rect(x: i32, y: i32, width: i32, height: i32) -> RECT {
    RECT { left: px(x), top: px(y), right: px(x + width), bottom: px(y + height) }
}

pub(super) unsafe fn fill(dc: HDC, r: &RECT, color: u32) {
    let b = CreateSolidBrush(color);
    FillRect(dc, r, b);
    DeleteObject(b);
}

pub(super) unsafe fn background(hwnd: HWND, dc: HDC) {
    let mut r = zeroed();
    GetClientRect(hwnd, &mut r);
    fill(dc, &r, Palette::get(contrast()).bg);
}

pub(super) unsafe fn rounded(dc: HDC, r: RECT, radius: i32, color: u32) {
    let brush = CreateSolidBrush(color);
    let before = SelectObject(dc, brush);
    let pen = SelectObject(dc, GetStockObject(NULL_PEN));
    RoundRect(dc, r.left, r.top, r.right, r.bottom, px(radius * 2), px(radius * 2));
    SelectObject(dc, pen);
    SelectObject(dc, before);
    DeleteObject(brush);
}

struct Fonts([HANDLE; 3]);
impl Fonts {
    unsafe fn load() -> Self {
        let fonts: [&[u8]; 3] = [
            include_bytes!("../../../assets/fonts/AlbertSans-Regular.ttf"),
            include_bytes!("../../../assets/fonts/AlbertSans-Bold.ttf"),
            include_bytes!("../../../assets/fonts/AzeretMono-SemiBold.ttf"),
        ];
        Self(fonts.map(|bytes| {
            let mut n = 0;
            AddFontMemResourceEx(bytes.as_ptr().cast(), bytes.len() as u32, null(), &raw mut n)
        }))
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for h in self.0 {
            if !h.is_null() {
                // SAFETY: each handle came from AddFontMemResourceEx and is removed once.
                unsafe {
                    RemoveFontMemResourceEx(h);
                }
            }
        }
    }
}

thread_local! {
    // SAFETY: the font bytes are part of the program, and Windows copies them.
    static FONTS:Fonts=unsafe{Fonts::load()};
    static SCENE:RefCell<Option<Scene>>=const {RefCell::new(None)};
}

#[derive(Clone, Copy)]
pub(super) enum Face {
    Body,
    Bold,
    Mono,
}

/// Loads the embedded fonts if nothing has drawn yet.
pub(super) fn fonts() {
    FONTS.with(|_| {});
}

unsafe fn font(face: Face, size: i32) -> HFONT {
    let (name, weight) = match face {
        Face::Body => ("Albert Sans", 400),
        Face::Bold => ("Albert Sans", 700),
        Face::Mono => ("Azeret Mono", 600),
    };
    CreateFontW(-px(size), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32, 0, 0, CLEARTYPE_QUALITY as u32, 0, w(name).as_ptr())
}

/// How wide `value` is in device pixels, in the face and size `text` would draw it.
pub(super) unsafe fn text_width(dc: HDC, value: &str, face: Face, size: i32) -> i32 {
    let font = font(face, size);
    let old = SelectObject(dc, font);
    let s = w(value);
    let mut extent: SIZE = zeroed();
    GetTextExtentPoint32W(dc, s.as_ptr(), s.len() as i32 - 1, &mut extent);
    SelectObject(dc, old);
    DeleteObject(font);
    extent.cx
}

pub(super) unsafe fn text(dc: HDC, mut r: RECT, value: &str, face: Face, size: i32, ink: u32, flags: u32) {
    let font = font(face, size);
    let old = SelectObject(dc, font);
    SetTextColor(dc, ink);
    DrawTextW(dc, w(value).as_ptr(), -1, &mut r, flags | DT_NOPREFIX);
    SelectObject(dc, old);
    DeleteObject(font);
}

// Retain one scaled bitmap. Dispose the decoder, memory stream and original
// panorama as soon as it has been drawn. Refresh on theme or DPI changes.
struct Scene {
    bitmap: HBITMAP,
    light: bool,
    width: i32,
    height: i32,
}
impl Drop for Scene {
    fn drop(&mut self) {
        // SAFETY: the Scene owns the bitmap, and nothing has it selected by now.
        unsafe {
            DeleteObject(self.bitmap);
        }
    }
}

unsafe fn decode(dc: HDC, width: i32, height: i32) -> Option<Scene> {
    let light = LIGHT.get();
    let bytes: &[u8] =
        if light { include_bytes!("../../../assets/afterglow-light.jpg") } else { include_bytes!("../../../assets/afterglow-dark.jpg") };
    let input = GdiplusStartupInput { GdiplusVersion: 1, SuppressExternalCodecs: 1, ..zeroed() };
    let mut token = 0;
    if GdiplusStartup(&mut token, &input, null_mut()) != 0 {
        return None;
    }
    let mut stream = SHCreateMemStream(bytes.as_ptr(), bytes.len() as u32);
    let mut img = null_mut();
    let mut success = None;
    if !stream.is_null() && GdipLoadImageFromStream(stream, &mut img) == 0 {
        let bitmap = CreateCompatibleBitmap(dc, width, height);
        let canvas = CreateCompatibleDC(dc);
        if !bitmap.is_null() && !canvas.is_null() {
            let prev = SelectObject(canvas, bitmap);
            let mut graphics = null_mut();
            if GdipCreateFromHDC(canvas, &mut graphics) == 0 {
                GdipSetInterpolationMode(graphics, InterpolationModeHighQualityBicubic);
                if GdipDrawImageRectI(graphics, img, 0, 0, width, height) == 0 {
                    success = Some(Scene { bitmap, light, width, height });
                }
                GdipDeleteGraphics(graphics);
            }
            SelectObject(canvas, prev);
        }
        if success.is_none() {
            DeleteObject(bitmap);
        }
        DeleteDC(canvas);
        GdipDisposeImage(img);
    }
    if !stream.is_null() {
        IUnknown_AtomicRelease(&mut stream);
    }
    GdiplusShutdown(token);
    success
}

unsafe fn art(dc: HDC, hc: bool, state: Look) {
    let r = rect(322, 20, 196, 98);
    let (width, height) = (r.right - r.left, r.bottom - r.top);
    if !hc
        && SCENE.with_borrow_mut(|cached| {
            if cached.as_ref().is_none_or(|s| s.light != LIGHT.get() || s.width != width || s.height != height) {
                *cached = decode(dc, width, height);
            }
            let Some(scene) = cached else {
                return false;
            };
            let sr = SaveDC(dc);
            let clip = CreateRoundRectRgn(r.left, r.top, r.right + 1, r.bottom + 1, px(14), px(14));
            ExtSelectClipRgn(dc, clip, RGN_AND);
            DeleteObject(clip);
            let src = CreateCompatibleDC(dc);
            let old = SelectObject(src, scene.bitmap);
            let ok = BitBlt(dc, r.left, r.top, width, height, src, 0, 0, SRCCOPY);
            SelectObject(src, old);
            DeleteDC(src);
            RestoreDC(dc, sr);
            ok != 0
        })
    {
        return;
    }
    let size = px(72);
    DrawIconEx(dc, px(384), px(32), winutil::make_icon(state, size as u32), size, size, 0, null_mut(), DI_NORMAL);
}

// Use the same font, line breaks and device pixels as DrawTextW. A character
// limit misses unbroken adapter names and differs between display scales.
// The accessible report and the log retain the complete names.
unsafe fn display_hint(dc: HDC, area: RECT, s: &view::Summary) -> &str {
    let Some(short) = s.compact_hint else { return &s.hint };
    let body = font(Face::Body, 14);
    let old = SelectObject(dc, body);
    let mut bounds = area;
    DrawTextW(dc, w(&s.hint).as_ptr(), -1, &mut bounds, DT_CALCRECT | DT_NOPREFIX | DT_WORDBREAK);
    SelectObject(dc, old);
    DeleteObject(body);
    if bounds.bottom > area.bottom || bounds.right > area.right {
        short
    } else {
        &s.hint
    }
}

unsafe fn report(dc: HDC, s: &view::Summary, p: &Palette, hc: bool) {
    const LINE: u32 = DT_SINGLELINE | DT_VCENTER;
    let (word, color) = match s.state {
        Look::InSync => ("[ok] CONNECTED", p.ok),
        Look::Waiting => ("[i] WAITING", p.wait),
        Look::Problem => ("[x] CHECK SETTINGS", p.error),
    };
    text(dc, rect(22, 15, 288, 20), word, Face::Mono, 12, color, LINE);
    text(dc, rect(21, 34, 295, 43), s.title, Face::Bold, 29, p.ink, LINE);
    let area = rect(22, 78, 286, 52);
    text(dc, area, display_hint(dc, area, s), Face::Body, 14, p.muted, DT_WORDBREAK);
    art(dc, hc, s.state);
    for (x, product, port, role) in [(22, "Proton VPN", &s.vpn, "Forwarded port"), (284, "qBittorrent", &s.client, s.caption)] {
        rounded(dc, rect(x, 136, 234, 88), 8, p.panel);
        text(dc, rect(x + 16, 144, 202, 23), product, Face::Bold, 15, p.ink, LINE);
        text(dc, rect(x + 16, 164, 204, 33), port, Face::Mono, 24, p.steel, LINE);
        text(dc, rect(x + 16, 195, 206, 21), role, Face::Body, 13, p.muted, LINE);
    }
    let pen = CreatePen(PS_SOLID, px(2), if hc { p.ink } else { p.action });
    let old = SelectObject(dc, pen);
    MoveToEx(dc, px(262), px(180), null_mut());
    LineTo(dc, px(277), px(180));
    MoveToEx(dc, px(271), px(174), null_mut());
    LineTo(dc, px(277), px(180));
    LineTo(dc, px(271), px(186));
    SelectObject(dc, old);
    DeleteObject(pen);
    text(dc, rect(22, 228, 496, 30), &s.cycle, Face::Mono, 12, p.muted, LINE | DT_CENTER);
}

unsafe fn button(dc: HDC, item: &DRAWITEMSTRUCT, p: &Palette, hc: bool, st: &super::Status) {
    let id = item.CtlID as usize;
    let caption = if id == ID_ADAPTER {
        crate::tray::picker::label(&st.settings.adapter)
    } else if id == ID_AI {
        super::ai_label(AI_ON.get()).to_string()
    } else if id == ID_PROMPT {
        String::new()
    } else {
        match ACTIONS.iter().find(|(n, _)| *n == id) {
            Some((_, base)) => label(id, base, hc).to_string(),
            None => return,
        }
    };
    let disabled = item.itemState & ODS_DISABLED != 0 || IsWindowEnabled(item.hwndItem) == 0;
    let primary = id == ID_SYNC;
    let focused = !disabled && (item.itemState & ODS_FOCUS != 0 || GetFocus() == item.hwndItem);
    let hover = !disabled && HOVER.get() == item.hwndItem;
    let pressed = !disabled && item.itemState & ODS_SELECTED != 0;
    let (bg, fg) = if disabled {
        (p.panel, p.muted)
    } else if pressed || (hc && hover) {
        (p.ink, p.bg)
    } else if primary && hover && !hc {
        (if LIGHT.get() { rgb(0x8D3406) } else { rgb(0xFF9254) }, p.on_action)
    } else if primary {
        (p.action, p.on_action)
    } else if hover {
        (p.hot, p.ink)
    } else {
        (p.panel, p.ink)
    };
    let border = if disabled && !hc {
        p.panel
    } else if focused || hover {
        p.steel
    } else if primary && !disabled {
        bg
    } else {
        p.line
    };
    let mut r = item.rcItem;
    rounded(dc, r, 6, border);
    let edge = if focused { px(3) } else { px(1).max(1) };
    InflateRect(&mut r, -edge, -edge);
    if focused {
        rounded(dc, r, 4, p.bg);
        InflateRect(&mut r, -px(2), -px(2));
    }
    rounded(dc, r, if focused { 2 } else { 5 }, bg);
    // Focus and press change the paint, never the ellipsis point or chevron.
    r = item.rcItem;
    InflateRect(&mut r, -px(5), -px(5));
    if id == ID_ADAPTER {
        // A chevron at the right edge says the button opens a list.
        let (cx, cy) = (r.right - px(20), (r.top + r.bottom) / 2);
        let pen = CreatePen(PS_SOLID, px(2), fg);
        let old = SelectObject(dc, pen);
        MoveToEx(dc, cx - px(5), cy - px(2), null_mut());
        LineTo(dc, cx, cy + px(3));
        LineTo(dc, cx + px(5), cy - px(2));
        SelectObject(dc, old);
        DeleteObject(pen);
        r.right -= px(28);
        r.left += px(12);
    }
    if id == ID_PROMPT {
        glyph(dc, &r, fg, PROMPT_COPIED.get());
        return;
    }
    let size = if id == ID_AI { 14 } else { 15 };
    text(dc, r, &caption, Face::Bold, size, fg, DT_SINGLELINE | DT_CENTER | DT_VCENTER | DT_END_ELLIPSIS);
}

/// The copy button's 18 px icon, centred: two squares, or a tick once the prompt is copied.
unsafe fn glyph(dc: HDC, r: &RECT, ink: u32, copied: bool) {
    let (x, y) = ((r.left + r.right) / 2 - px(9), (r.top + r.bottom) / 2 - px(9));
    let at = |dx: i32, dy: i32| POINT { x: x + px(dx), y: y + px(dy) };
    let pen = CreatePen(PS_SOLID, px(2), ink);
    let old_pen = SelectObject(dc, pen);
    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
    if copied {
        let tick = [at(3, 9), at(7, 13), at(15, 5)];
        Polyline(dc, tick.as_ptr(), tick.len() as i32);
    } else {
        let back = [at(12, 4), at(12, 2), at(2, 2), at(2, 12), at(4, 12)];
        Polyline(dc, back.as_ptr(), back.len() as i32);
        RoundRect(dc, x + px(6), y + px(6), x + px(17), y + px(17), px(4), px(4));
    }
    SelectObject(dc, old_brush);
    SelectObject(dc, old_pen);
    DeleteObject(pen);
}

pub(super) unsafe fn draw(item: &DRAWITEMSTRUCT, st: &super::Status) {
    FONTS.with(|_| {});
    let hc = contrast();
    let palette = Palette::get(hc);
    let width = item.rcItem.right - item.rcItem.left;
    let height = item.rcItem.bottom - item.rcItem.top;
    let mem = CreateCompatibleDC(item.hDC);
    let frame = CreateCompatibleBitmap(item.hDC, width, height);
    let dc = if mem.is_null() || frame.is_null() { item.hDC } else { mem };
    let old = if dc == mem { SelectObject(mem, frame) } else { null_mut() };
    let saved = SaveDC(dc);
    fill(dc, &item.rcItem, palette.bg);
    SetBkMode(dc, TRANSPARENT as i32);
    if item.CtlID as usize == ID_REPORT {
        report(dc, &view::Summary::new(st), &palette, hc);
    } else {
        button(dc, item, &palette, hc, st);
    }
    RestoreDC(dc, saved);
    if dc == mem {
        BitBlt(item.hDC, 0, 0, width, height, mem, 0, 0, SRCCOPY);
        SelectObject(dc, old);
    }
    DeleteObject(frame);
    DeleteDC(mem);
}

#[cfg(test)]
#[test]
fn both_landscapes_load_with_the_built_in_decoder() {
    let previous = LIGHT.get();
    // SAFETY: each handle is created here, checked by the calls that use it and freed once.
    unsafe {
        let screen = GetDC(null_mut());
        let mut skies = Vec::new();
        for light in [false, true] {
            LIGHT.set(light);
            let scene = decode(screen, 196, 98).expect("the landscape is drawn");
            let dc = CreateCompatibleDC(screen);
            let old = SelectObject(dc, scene.bitmap);
            let pixels: std::collections::HashSet<u32> = (0..98 * 196).map(|i| GetPixel(dc, i % 196, i / 196)).collect();
            skies.push(GetPixel(dc, 4, 4));
            SelectObject(dc, old);
            DeleteDC(dc);
            assert!(pixels.len() > 500, "only {} colours", pixels.len());
        }
        ReleaseDC(null_mut(), screen);
        assert_ne!(skies[0], skies[1]);
    }
    LIGHT.set(previous);
}

#[cfg(test)]
#[test]
fn long_adapter_names_fit_visually_and_remain_available_to_screen_readers() {
    fonts();
    let mut st = super::Status {
        outcome: Some(Outcome::InSync { port: 49500 }),
        checked: String::new(),
        proton: Some(49500),
        qbit: Some(49500),
        settings: Default::default(),
        rebound: None,
    };
    let normal = view::Summary::new(&st);
    let long = "VirtualNetworkAdapter".repeat(6);
    st.rebound = Some(sync::Rebound { from: long.clone(), to: "ProTUN".into() });
    let fixed = view::Summary::new(&st);
    assert!(fixed.spoken().contains(&long));
    assert!(fixed.spoken().contains("ProTUN"));
    st.outcome = Some(Outcome::Problem(sync::IFACE_FAILED.into()));
    let help = view::Summary::new(&st);
    let [next, stopped, banned, address] =
        [&format!("{}, next try at 00:00.", sync::LOGIN_REJECTED), sync::LOGIN_REJECTED, sync::BANNED, sync::BAD_ADDRESS].map(|m| {
            st.outcome = Some(Outcome::Problem(m.into()));
            view::Summary::new(&st)
        });
    let previous = DPI.get();
    // SAFETY: the device context and fonts are created here and freed once, after the old font is
    // selected back.
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        assert!(!dc.is_null());
        for dpi in [96, 120, 144, 168, 192] {
            DPI.set(dpi);
            let area = rect(22, 78, 286, 52);
            assert_eq!(display_hint(dc, area, &normal), normal.hint);
            assert!(display_hint(dc, area, &fixed).contains("log"));
            assert!(display_hint(dc, area, &help).contains("Network interface"));
            let body = font(Face::Body, 14);
            let old = SelectObject(dc, body);
            for s in [&normal, &fixed, &help, &next, &stopped, &banned, &address] {
                let mut used = area;
                let hint = w(display_hint(dc, area, s));
                DrawTextW(dc, hint.as_ptr(), -1, &mut used, DT_CALCRECT | DT_NOPREFIX | DT_WORDBREAK);
                assert!(used.right <= area.right && used.bottom <= area.bottom, "{} at {dpi} dpi", s.title);
            }
            SelectObject(dc, old);
            DeleteObject(body);
        }
        DeleteDC(dc);
    }
    DPI.set(previous);
}
