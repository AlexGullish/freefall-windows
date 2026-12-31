//! The Windows drawing layer: one transparent, click-through layered window
//! per display (`UpdateLayeredWindow` with GDI+ painting), a tray icon to
//! pause/resume drawing and erase everything, and click handling matching the
//! macOS `DrawOverlay` (left click dismisses, right click opens the menu,
//! answer cards copy and dismiss, the close button erases one drawing).
//!
//! All coordinates are global physical pixels (the process is per-monitor
//! DPI aware). The session thread pushes snapshots through `Overlay::sync`;
//! a thread of its own owns every window and paints at 60 Hz while drawings
//! are on screen.

use std::cell::Cell;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use freefall_client_core::backend::{Overlay, OverlayChange};
use freefall_client_core::draw::{DrawItem, DrawShape};
use freefall_client_core::protocol::brain::{DrawBy, DrawEvent, DrawKind};
use windows::Win32::Foundation::{COLORREF, GlobalFree, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::core::BOOL;
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetMonitorInfoW, HDC, HGDIOBJ,
    HMONITOR, MONITORINFO, SelectObject,
};
use windows::Win32::Graphics::GdiPlus::{
    GdipCreateBitmapFromScan0, GdipDeleteGraphics, GdipDisposeImage, GdipGetImageGraphicsContext, GpImage,
    GdiplusShutdown, GdiplusStartup, GdiplusStartupInput, GdiplusStartupOutput, GpBitmap, GpGraphics, Ok as GpOk,
};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow, DispatchMessageW,
    GetCursorPos, GetMessageW, HTCLIENT, HTTRANSPARENT, IDC_ARROW, IDI_APPLICATION, KillTimer,
    LoadCursorW, LoadIconW, MA_NOACTIVATE, MF_GRAYED, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage,
    RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SetForegroundWindow, SetTimer, ShowWindow, TPM_LEFTALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD,
    TPM_RIGHTBUTTON, TPM_TOPALIGN, TrackPopupMenu, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WM_APP,
    WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_NCHITTEST,
    WM_NULL, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_OVERLAPPED, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use super::overlay_paint::{self, Renderer};
use crate::drawlayer::{self, Hit};

const CLASS_NAME: PCWSTR = w!("FreefallDrawOverlay");
const WAKE_MSG: u32 = WM_APP + 1;
const TRAY_MSG: u32 = WM_APP + 2;
const TIMER_ID: usize = 1;
const TRAY_ID: u32 = 1;

const CMD_TOGGLE_PAUSE: usize = 1;
const CMD_TRAY_CLEAR: usize = 2;
const CMD_ERASE_ONE: usize = 10;
const CMD_ERASE_WINDOW: usize = 11;
const CMD_ERASE_ALL: usize = 12;

struct Shared {
    items: Vec<DrawItem>,
    generation: u64,
    events: Vec<DrawEvent>,
    changes: Vec<OverlayChange>,
}

struct Layer {
    hwnd: HWND,
    bounds: [f64; 4],
    memdc: HDC,
    hbmp: windows::Win32::Graphics::Gdi::HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
    w: i32,
    h: i32,
    shown: bool,
}

impl Layer {
    fn destroy(&mut self) {
        unsafe {
            if !self.bits.is_null() {
                let _ = SelectObject(self.memdc, self.old);
                let _ = DeleteObject(HGDIOBJ(self.hbmp.0));
                let _ = DeleteDC(self.memdc);
                self.bits = null_mut();
            }
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
        self.hwnd = HWND::default();
    }

    fn hide(&mut self) {
        if self.shown {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }
}

enum MenuRequest {
    Item { index: usize, window: Option<u64>, x: i32, y: i32 },
}

struct Engine {
    shared: Arc<Mutex<Shared>>,
    paused: Arc<AtomicBool>,
    control: HWND,
    renderer: Renderer,
    layers: Vec<Layer>,
    items: Vec<DrawItem>,
    generation: u64,
    hover: Option<usize>,
    timer_on: bool,
    tray_added: bool,
    in_menu: bool,
}

thread_local! {
    static ENGINE: Cell<*mut Engine> = const { Cell::new(null_mut()) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn cursor() -> (f64, f64) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x as f64, p.y as f64)
}

fn point_in([x, y, w, h]: [f64; 4], p: (f64, f64)) -> bool {
    p.0 >= x && p.0 <= x + w && p.1 >= y && p.1 <= y + h
}

fn dark_theme() -> bool {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("AppsUseLightTheme");
    let mut data = 1u32;
    let mut len = size_of::<u32>() as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut len),
        )
    }
    .is_ok();
    ok && data == 0
}

unsafe extern "system" fn enum_monitor(
    hmon: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    data: LPARAM,
) -> BOOL {
    unsafe {
        let out = &mut *(data.0 as *mut Vec<[f64; 4]>);
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            let r = info.rcMonitor;
            out.push([
                r.left as f64,
                r.top as f64,
                (r.right - r.left) as f64,
                (r.bottom - r.top) as f64,
            ]);
        }
    }
    BOOL(1)
}

fn monitors() -> Vec<[f64; 4]> {
    let mut out: Vec<[f64; 4]> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(enum_monitor), LPARAM(&mut out as *mut _ as isize));
    }
    if out.is_empty() {
        out.push([0.0, 0.0, 1920.0, 1080.0]);
    }
    out
}

fn push_event(shared: &Arc<Mutex<Shared>>, e: DrawEvent) {
    if let Ok(mut s) = shared.lock() {
        s.events.push(e);
    }
}

fn push_change(shared: &Arc<Mutex<Shared>>, c: OverlayChange) {
    if let Ok(mut s) = shared.lock() {
        s.changes.push(c);
    }
}

fn names(items: &[DrawItem]) -> Option<Vec<String>> {
    let v: Vec<String> = items.iter().filter_map(|it| it.spec.id.clone()).collect();
    if v.is_empty() { None } else { Some(v) }
}

fn copy_text(hwnd: HWND, text: &str) {
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = units.len() * 2;
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return;
        }
        let _ = EmptyClipboard();
        if let Ok(hglobal) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
            let dst = GlobalLock(hglobal);
            if !dst.is_null() {
                std::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, dst as *mut u8, bytes);
                let _ = GlobalUnlock(hglobal);
                if SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(hglobal.0))).is_err() {
                    let _ = GlobalFree(Some(hglobal));
                }
            } else {
                let _ = GlobalFree(Some(hglobal));
            }
        }
        let _ = CloseClipboard();
    }
}

impl Engine {
    fn tick(&mut self) {
        {
            if let Ok(s) = self.shared.lock()
                && s.generation != self.generation
            {
                self.generation = s.generation;
                self.items = s.items.clone();
                self.hover = None;
            }
        }
        let now = Instant::now();
        let pointer = cursor();
        if self.items.is_empty() {
            self.hover = None;
            if self.timer_on {
                unsafe {
                    let _ = KillTimer(Some(self.control), TIMER_ID);
                }
                self.timer_on = false;
            }
            for l in &mut self.layers {
                l.hide();
            }
            return;
        }
        if !self.timer_on {
            unsafe {
                SetTimer(Some(self.control), TIMER_ID, 16, None);
            }
            self.timer_on = true;
        }
        self.ensure_layers();
        // Hover (Swift `step`): only shapes and close buttons show a close
        // button; cards carry their own controls.
        self.hover = self.hit_at(pointer).and_then(|h| match h {
            Hit::Shape(i) | Hit::Close(i) => Some(i),
            Hit::Card(_) => None,
        });
        self.render_layers(pointer, now);
    }

    fn ensure_layers(&mut self) {
        let want = monitors();
        let same = want.len() == self.layers.len()
            && want
                .iter()
                .zip(self.layers.iter())
                .all(|(a, b)| *a == b.bounds);
        if same {
            return;
        }
        for l in &mut self.layers {
            l.destroy();
        }
        self.layers.clear();
        let Ok(instance) = (unsafe { GetModuleHandleW(None) }) else {
            return;
        };
        for bounds in want {
            let x = bounds[0] as i32;
            let y = bounds[1] as i32;
            let w = bounds[2] as i32;
            let h = bounds[3] as i32;
            let ex = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = unsafe {
                CreateWindowExW(
                    ex,
                    CLASS_NAME,
                    w!("Freefall drawings"),
                    WS_POPUP,
                    x,
                    y,
                    w.max(1),
                    h.max(1),
                    None,
                    None,
                    Some(instance.into()),
                    None,
                )
            };
            let Ok(hwnd) = hwnd else {
                continue;
            };
            self.layers.push(Layer {
                hwnd,
                bounds,
                memdc: HDC::default(),
                hbmp: windows::Win32::Graphics::Gdi::HBITMAP::default(),
                old: HGDIOBJ::default(),
                bits: null_mut(),
                w: 0,
                h: 0,
                shown: false,
            });
        }
    }

    fn hit_at(&self, p: (f64, f64)) -> Option<Hit> {
        if self.items.is_empty() {
            return None;
        }
        let bounds = self
            .layers
            .iter()
            .find(|l| point_in(l.bounds, p))
            .or_else(|| self.layers.first())
            .map(|l| l.bounds)?;
        let m = overlay_paint::measure_of(&self.renderer);
        let layout = drawlayer::layout(&self.items, bounds, p, &m);
        drawlayer::hit_test(p, &self.items, &layout, self.hover, Instant::now())
    }

    fn render_layers(&mut self, pointer: (f64, f64), now: Instant) {
        let m = overlay_paint::measure_of(&self.renderer);
        for layer in &mut self.layers {
            let bounds = layer.bounds;
            let layout = drawlayer::layout(&self.items, bounds, pointer, &m);
            let touching: Vec<usize> = self
                .items
                .iter()
                .enumerate()
                .filter(|(_, it)| drawlayer::touches(it, bounds, pointer))
                .map(|(i, _)| i)
                .collect();
            if touching.is_empty() {
                layer.hide();
                continue;
            }
            // Union of every drawing's box on this display, padded for
            // shadows, glow, labels and the hover close button.
            let mut minx = f64::INFINITY;
            let mut miny = f64::INFINITY;
            let mut maxx = f64::NEG_INFINITY;
            let mut maxy = f64::NEG_INFINITY;
            let mut add = |r: [f64; 4], pad: f64| {
                minx = minx.min(r[0] - pad);
                miny = miny.min(r[1] - pad);
                maxx = maxx.max(r[0] + r[2] + pad);
                maxy = maxy.max(r[1] + r[3] + pad);
            };
            for &i in &touching {
                let it = &self.items[i];
                if drawlayer::is_card(it) {
                    if let Some(r) = layout.cards.get(&i) {
                        add(*r, 48.0);
                    }
                } else {
                    add(it.place.rect, 64.0);
                    add([it.place.anchor.0, it.place.anchor.1, 0.0, 0.0], 96.0);
                    if let Some(pts) = drawlayer::item_path(it) {
                        let (mut x0, mut y0, mut x1, mut y1) =
                            (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
                        for (x, y) in &pts {
                            x0 = x0.min(*x);
                            y0 = y0.min(*y);
                            x1 = x1.max(*x);
                            y1 = y1.max(*y);
                        }
                        if x0.is_finite() && y0.is_finite() && x1 >= x0 && y1 >= y0 {
                            add([x0, y0, x1 - x0, y1 - y0], 40.0);
                        }
                    }
                    if let Some(solids) = layout.solids.get(&i) {
                        for r in solids {
                            add(*r, 36.0);
                        }
                    }
                }
            }
            let bx = minx.max(bounds[0]).floor();
            let by = miny.max(bounds[1]).floor();
            let bx2 = maxx.min(bounds[0] + bounds[2]).ceil();
            let by2 = maxy.min(bounds[1] + bounds[3]).ceil();
            let x = bx as i32;
            let y = by as i32;
            let w = (bx2 - bx) as i32;
            let h = (by2 - by) as i32;
            if w <= 0 || h <= 0 {
                layer.hide();
                continue;
            }
            if let Err(e) = ensure_surface(layer, w, h) {
                let _ = e;
                layer.hide();
                continue;
            }
            // Paint into the DIB through a GDI+ bitmap over the same bits.
            let mut bmp: *mut GpBitmap = null_mut();
            let mut g: *mut GpGraphics = null_mut();
            let ok = unsafe {
                GdipCreateBitmapFromScan0(w, h, w * 4, 0xE200B, Some(layer.bits as *const u8), &mut bmp) == GpOk
                    && GdipGetImageGraphicsContext(bmp as *mut GpImage, &mut g) == GpOk
            };
            if ok {
                overlay_paint::paint(
                    &self.renderer,
                    g,
                    &self.items,
                    &layout,
                    self.hover,
                    bounds,
                    pointer,
                    (x as f64, y as f64),
                    now,
                );
                unsafe {
                    let _ = GdipDeleteGraphics(g);
                }
            }
            if !bmp.is_null() {
                unsafe {
                    let _ = GdipDisposeImage(bmp as *mut GpImage);
                }
            }
            let dst = POINT { x, y };
            let size = SIZE { cx: w, cy: h };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let updated = unsafe {
                UpdateLayeredWindow(
                    layer.hwnd,
                    None,
                    Some(&dst),
                    Some(&size),
                    Some(layer.memdc),
                    Some(&src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
            };
            if updated.is_ok() && !layer.shown {
                unsafe {
                    let _ = ShowWindow(layer.hwnd, SW_SHOWNOACTIVATE);
                }
                layer.shown = true;
            }
        }
    }

    fn dismiss(&mut self, index: usize) {
        if index >= self.items.len() {
            return;
        }
        let item = self.items.remove(index);
        self.hover = None;
        push_change(
            &self.shared,
            OverlayChange::Dismiss {
                name: item.spec.id.clone(),
                index,
            },
        );
        push_event(
            &self.shared,
            DrawEvent {
                kind: DrawKind::Dismissed,
                ids: item.spec.id.clone().map(|s| vec![s]),
                by: Some(DrawBy::User),
            },
        );
    }

    fn clear_all(&mut self, by_user: bool) {
        if self.items.is_empty() {
            return;
        }
        let gone = std::mem::take(&mut self.items);
        self.hover = None;
        push_change(&self.shared, OverlayChange::Clear);
        if by_user {
            push_event(
                &self.shared,
                DrawEvent {
                    kind: DrawKind::Cleared,
                    ids: names(&gone),
                    by: Some(DrawBy::User),
                },
            );
        }
    }

    fn dismiss_window(&mut self, window: u64) {
        let (gone, kept): (Vec<DrawItem>, Vec<DrawItem>) = std::mem::take(&mut self.items)
            .into_iter()
            .partition(|it| it.window == Some(window));
        if gone.is_empty() {
            self.items = kept;
            return;
        }
        self.items = kept;
        self.hover = None;
        push_change(&self.shared, OverlayChange::DismissWindow { window });
        push_event(
            &self.shared,
            DrawEvent {
                kind: DrawKind::Dismissed,
                ids: names(&gone),
                by: Some(DrawBy::User),
            },
        );
    }

    fn set_paused(&mut self, on: bool) {
        if self.paused.load(Ordering::SeqCst) == on {
            return;
        }
        self.paused.store(on, Ordering::SeqCst);
        if on {
            self.clear_all(false);
            push_change(&self.shared, OverlayChange::Paused(true));
        } else {
            push_change(&self.shared, OverlayChange::Paused(false));
        }
        push_event(
            &self.shared,
            DrawEvent {
                kind: if on { DrawKind::Paused } else { DrawKind::Resumed },
                ids: None,
                by: Some(DrawBy::User),
            },
        );
    }

    /// Returns a menu request instead of opening the menu, so the caller can
    /// drop its borrow before the modal popup loop runs.
    fn click(&mut self, right: bool) -> Option<MenuRequest> {
        let p = cursor();
        let hit = self.hit_at(p)?;
        match hit {
            Hit::Close(i) => {
                self.dismiss(i);
                None
            }
            Hit::Shape(i) => {
                if right {
                    let window = self.items.get(i).and_then(|it| it.window);
                    Some(MenuRequest::Item {
                        index: i,
                        window,
                        x: p.0 as i32,
                        y: p.1 as i32,
                    })
                } else {
                    self.dismiss(i);
                    None
                }
            }
            Hit::Card(i) => {
                if right {
                    let window = self.items.get(i).and_then(|it| it.window);
                    return Some(MenuRequest::Item {
                        index: i,
                        window,
                        x: p.0 as i32,
                        y: p.1 as i32,
                    });
                }
                let is_answer = self
                    .items
                    .get(i)
                    .is_some_and(|it| it.spec.shape == DrawShape::Answer);
                if !is_answer {
                    // Note cards take no click (Swift: only the answer card
                    // has a tap gesture; note cards ignore left clicks).
                    return None;
                }
                let bounds = self
                    .layers
                    .iter()
                    .find(|l| point_in(l.bounds, p))
                    .or_else(|| self.layers.first())
                    .map(|l| l.bounds);
                let mut copy = false;
                let mut dismiss = true;
                if let Some(bounds) = bounds {
                    let m = overlay_paint::measure_of(&self.renderer);
                    let layout = drawlayer::layout(&self.items, bounds, p, &m);
                    if let Some(card) = layout.cards.get(&i).copied() {
                        if point_in(drawlayer::answer_copy_rect(card), p) {
                            copy = true;
                            dismiss = false;
                        } else if point_in(drawlayer::answer_close_rect(card), p) {
                            copy = false;
                            dismiss = true;
                        } else {
                            // Anywhere else on the answer card dismisses it.
                            copy = false;
                            dismiss = true;
                        }
                    }
                }
                if copy {
                    let text = self.items[i].spec.text.as_deref().unwrap_or("").trim().to_string();
                    copy_text(self.control, &text);
                } else if dismiss {
                    self.dismiss(i);
                }
                None
            }
        }
    }
}

fn ensure_surface(layer: &mut Layer, w: i32, h: i32) -> Result<(), String> {
    if layer.w == w && layer.h == h && !layer.bits.is_null() {
        return Ok(());
    }
    unsafe {
        if !layer.bits.is_null() {
            let _ = SelectObject(layer.memdc, layer.old);
            let _ = DeleteObject(HGDIOBJ(layer.hbmp.0));
            let _ = DeleteDC(layer.memdc);
            layer.bits = null_mut();
            layer.w = 0;
            layer.h = 0;
        }
        let memdc = CreateCompatibleDC(None);
        if memdc.is_invalid() {
            return Err("drawing overlay: no memory DC".into());
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [Default::default()],
        };
        let mut bits: *mut c_void = null_mut();
        let hbmp = match CreateDIBSection(Some(memdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(h) => h,
            Err(e) => {
                let _ = DeleteDC(memdc);
                return Err(format!("drawing overlay: no DIB: {e}"));
            }
        };
        let old = SelectObject(memdc, HGDIOBJ(hbmp.0));
        layer.memdc = memdc;
        layer.hbmp = hbmp;
        layer.old = old;
        layer.bits = bits;
        layer.w = w;
        layer.h = h;
    }
    Ok(())
}

fn handle_menu_command(ptr: *mut Engine, cmd: usize, index: usize, window: Option<u64>) {
    let e = unsafe { &mut *ptr };
    match cmd as usize {
        CMD_TOGGLE_PAUSE => {
            let on = !e.paused.load(Ordering::SeqCst);
            e.set_paused(on);
        }
        CMD_TRAY_CLEAR => e.clear_all(true),
        CMD_ERASE_ONE => e.dismiss(index),
        CMD_ERASE_WINDOW => {
            if let Some(w) = window {
                e.dismiss_window(w);
            }
        }
        CMD_ERASE_ALL => e.clear_all(true),
        _ => {}
    }
}

fn show_item_menu(ptr: *mut Engine, req: MenuRequest) {
    let MenuRequest::Item {
        index,
        window,
        x,
        y,
    } = req;
    unsafe {
        let control = (*ptr).control;
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let one = wide("Erase this drawing");
        let _ = AppendMenuW(menu, MF_STRING, CMD_ERASE_ONE, PCWSTR(one.as_ptr()));
        if window.is_some() {
            let w = wide("Erase drawings in this window");
            let _ = AppendMenuW(menu, MF_STRING, CMD_ERASE_WINDOW, PCWSTR(w.as_ptr()));
        }
        let all = wide("Erase all drawings");
        let _ = AppendMenuW(menu, MF_STRING, CMD_ERASE_ALL, PCWSTR(all.as_ptr()));
        let _ = SetForegroundWindow(control);
        (*ptr).in_menu = true;
        let res = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN | TPM_NONOTIFY,
            x,
            y,
            None,
            control,
            None,
        );
        (*ptr).in_menu = false;
        let _ = PostMessageW(Some(control), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        let cmd = res.0 as usize;
        if cmd != 0 {
            handle_menu_command(ptr, cmd, index, window);
        }
    }
}

fn show_tray_menu(ptr: *mut Engine) {
    unsafe {
        let control = (*ptr).control;
        let paused = (*ptr).paused.load(Ordering::SeqCst);
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let toggle = wide(if paused { "Resume drawing" } else { "Pause drawing" });
        let _ = AppendMenuW(menu, MF_STRING, CMD_TOGGLE_PAUSE, PCWSTR(toggle.as_ptr()));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let empty = (*ptr).items.is_empty();
        let clear = wide("Erase all drawings");
        let flags = if empty { MF_STRING | MF_GRAYED } else { MF_STRING };
        let _ = AppendMenuW(menu, flags, CMD_TRAY_CLEAR, PCWSTR(clear.as_ptr()));
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let _ = SetForegroundWindow(control);
        (*ptr).in_menu = true;
        let res = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_TOPALIGN | TPM_NONOTIFY,
            p.x,
            p.y,
            None,
            control,
            None,
        );
        (*ptr).in_menu = false;
        let _ = PostMessageW(Some(control), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        let cmd = res.0 as usize;
        if cmd != 0 {
            handle_menu_command(ptr, cmd, 0, None);
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let ptr = ENGINE.with(|c| c.get());
    if !ptr.is_null() {
        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }
        if msg == WM_CLOSE && hwnd == unsafe { (*ptr).control } {
            unsafe {
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        if msg == WM_DESTROY && hwnd == unsafe { (*ptr).control } {
            unsafe {
                PostQuitMessage(0);
            }
            return LRESULT(0);
        }
        let busy = unsafe { (*ptr).in_menu };
        if !busy {
            match msg {
                WAKE_MSG => {
                    unsafe {
                        (*ptr).tick();
                    }
                    return LRESULT(0);
                }
                WM_TIMER => {
                    if hwnd == unsafe { (*ptr).control } {
                        unsafe {
                            (*ptr).tick();
                        }
                        return LRESULT(0);
                    }
                }
                TRAY_MSG => {
                    if hwnd == unsafe { (*ptr).control } {
                        let event = (lparam.0 as u32) & 0xFFFF;
                        if event == WM_RBUTTONUP
                            || event == WM_LBUTTONUP
                            || event == WM_CONTEXTMENU
                        {
                            show_tray_menu(ptr);
                        }
                        return LRESULT(0);
                    }
                }
                WM_NCHITTEST => {
                    let is_layer = unsafe { (*ptr).layers.iter().any(|l| l.hwnd == hwnd) };
                    if is_layer {
                        let p = cursor();
                        let hit = unsafe { (*ptr).hit_at(p) };
                        let over = unsafe {
                            (*ptr)
                                .layers
                                .iter()
                                .find(|l| l.hwnd == hwnd)
                                .is_some_and(|l| point_in(l.bounds, p))
                        };
                        if hit.is_some() && over {
                            return LRESULT(HTCLIENT as isize);
                        }
                        return LRESULT(HTTRANSPARENT as isize);
                    }
                }
                WM_LBUTTONDOWN | WM_RBUTTONDOWN => {
                    let is_layer = unsafe { (*ptr).layers.iter().any(|l| l.hwnd == hwnd) };
                    if is_layer {
                        let right = msg == WM_RBUTTONDOWN;
                        let req = unsafe { (*ptr).click(right) };
                        if let Some(req) = req {
                            show_item_menu(ptr, req);
                        }
                        return LRESULT(0);
                    }
                }
                _ => {}
            }
        } else if matches!(msg, WM_TIMER | WAKE_MSG | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_NCHITTEST) {
            return LRESULT(0);
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn add_tray(control: HWND) -> bool {
    unsafe {
        let Ok(icon) = LoadIconW(None, IDI_APPLICATION) else {
            return false;
        };
        let mut nid: NOTIFYICONDATAW = zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = control;
        nid.uID = TRAY_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = TRAY_MSG;
        nid.hIcon = icon;
        let tip = wide("Freefall drawings");
        for (i, u) in tip.iter().take(127).enumerate() {
            nid.szTip[i] = *u;
        }
        Shell_NotifyIconW(NIM_ADD, &nid).as_bool()
    }
}

fn remove_tray(control: HWND) {
    unsafe {
        let mut nid: NOTIFYICONDATAW = zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = control;
        nid.uID = TRAY_ID;
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

impl Engine {
    fn shutdown(&mut self) {
        if self.timer_on {
            unsafe {
                let _ = KillTimer(Some(self.control), TIMER_ID);
            }
            self.timer_on = false;
        }
        if self.tray_added {
            remove_tray(self.control);
            self.tray_added = false;
        }
        for l in &mut self.layers {
            l.destroy();
        }
        self.layers.clear();
        unsafe {
            let _ = DestroyWindow(self.control);
        }
        self.control = HWND::default();
    }
}

fn run_thread(
    shared: Arc<Mutex<Shared>>,
    paused: Arc<AtomicBool>,
    hwnd_out: Arc<AtomicIsize>,
    ready: mpsc::Sender<Result<isize, String>>,
) {
    unsafe {
        let mut token = 0usize;
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: BOOL(0),
            SuppressExternalCodecs: BOOL(0),
        };
        let mut output: GdiplusStartupOutput = zeroed();
        if GdiplusStartup(&mut token, &input, &mut output) != GpOk {
            let _ = ready.send(Err("drawing overlay: GDI+ did not start".into()));
            return;
        }
        let instance = match GetModuleHandleW(None) {
            Ok(i) => i,
            Err(e) => {
                GdiplusShutdown(token);
                let _ = ready.send(Err(format!("drawing overlay: module: {e}")));
                return;
            }
        };
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: Default::default(),
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: instance.into(),
            hIcon: Default::default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: Default::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: CLASS_NAME,
            hIconSm: Default::default(),
        };
        RegisterClassExW(&wc);
        let control = match CreateWindowExW(
            Default::default(),
            CLASS_NAME,
            w!("Freefall draw layer"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                GdiplusShutdown(token);
                let _ = ready.send(Err(format!("drawing overlay: window: {e}")));
                return;
            }
        };
        let renderer = match Renderer::new(dark_theme()) {
            Ok(r) => r,
            Err(e) => {
                let _ = DestroyWindow(control);
                GdiplusShutdown(token);
                let _ = ready.send(Err(e));
                return;
            }
        };
        let tray_added = add_tray(control);
        let engine = Box::new(Engine {
            shared,
            paused,
            control,
            renderer,
            layers: Vec::new(),
            items: Vec::new(),
            generation: u64::MAX,
            hover: None,
            timer_on: false,
            tray_added,
            in_menu: false,
        });
        let ptr = Box::into_raw(engine);
        ENGINE.with(|c| c.set(ptr));
        hwnd_out.store(control.0 as isize, Ordering::SeqCst);
        let _ = ready.send(Ok(control.0 as isize));
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        ENGINE.with(|c| c.set(null_mut()));
        let mut engine = Box::from_raw(ptr);
        engine.shutdown();
        drop(engine);
        GdiplusShutdown(token);
    }
}

/// The Windows drawing overlay (`Overlay`).
pub struct WinOverlay {
    shared: Arc<Mutex<Shared>>,
    paused: Arc<AtomicBool>,
    hwnd: Arc<AtomicIsize>,
    thread: Option<JoinHandle<()>>,
}

impl WinOverlay {
    pub fn new() -> Result<WinOverlay, String> {
        let shared = Arc::new(Mutex::new(Shared {
            items: Vec::new(),
            generation: 0,
            events: Vec::new(),
            changes: Vec::new(),
        }));
        let paused = Arc::new(AtomicBool::new(false));
        let hwnd = Arc::new(AtomicIsize::new(0));
        let (tx, rx) = mpsc::channel();
        let t_shared = Arc::clone(&shared);
        let t_paused = Arc::clone(&paused);
        let t_hwnd = Arc::clone(&hwnd);
        let thread = thread::Builder::new()
            .name("freefall-draw-overlay".into())
            .spawn(move || run_thread(t_shared, t_paused, t_hwnd, tx))
            .map_err(|e| format!("drawing overlay: thread: {e}"))?;
        match rx.recv() {
            Ok(Ok(_)) => Ok(WinOverlay {
                shared,
                paused,
                hwnd,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                let _ = thread.join();
                Err("drawing overlay: thread stopped before starting".into())
            }
        }
    }
}

impl Overlay for WinOverlay {
    /// Full-screen capture grabs the composited display, so drawings are in
    /// its frames (Private mode captures only the bound app's windows).
    fn visible_in_frames(&self) -> bool {
        true
    }

    fn paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    fn pointer(&self) -> Option<(f64, f64)> {
        let mut p = POINT::default();
        let ok = unsafe { GetCursorPos(&mut p) }.is_ok();
        if ok {
            Some((p.x as f64, p.y as f64))
        } else {
            None
        }
    }

    fn sync(&mut self, items: &[DrawItem]) {
        if let Ok(mut s) = self.shared.lock() {
            s.items = items.to_vec();
            s.generation = s.generation.wrapping_add(1);
        }
        let h = self.hwnd.load(Ordering::SeqCst);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as *mut c_void)), WAKE_MSG, WPARAM(0), LPARAM(0));
            }
        }
    }

    fn take_events(&mut self) -> Vec<DrawEvent> {
        if let Ok(mut s) = self.shared.lock() {
            std::mem::take(&mut s.events)
        } else {
            Vec::new()
        }
    }

    fn take_changes(&mut self) -> Vec<OverlayChange> {
        if let Ok(mut s) = self.shared.lock() {
            std::mem::take(&mut s.changes)
        } else {
            Vec::new()
        }
    }
}

impl Drop for WinOverlay {
    fn drop(&mut self) {
        let h = self.hwnd.swap(0, Ordering::SeqCst);
        if h != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(h as *mut c_void)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use freefall_client_core::draw::{DrawPlacement, DrawSpec};
    use std::time::Duration;

    fn box_item() -> DrawItem {
        let mut spec = DrawSpec::new(DrawShape::Box);
        spec.nums = vec![20, 20, 120, 100];
        spec.id = Some("b1".into());
        DrawItem {
            spec,
            place: DrawPlacement {
                rect: [20.0, 20.0, 120.0, 100.0],
                points: vec![(20.0, 20.0), (140.0, 20.0), (140.0, 120.0), (20.0, 120.0), (20.0, 20.0)],
                anchor: (80.0, 70.0),
            },
            start: Instant::now() - Duration::from_secs(1),
            until: None,
            draw_time: 0.45,
            window: None,
            on_element: false,
        }
    }

    #[test]
    fn the_overlay_starts_syncs_and_stops_cleanly() {
        let mut o = WinOverlay::new().expect("overlay starts");
        assert!(!o.paused());
        o.sync(&[box_item()]);
        std::thread::sleep(Duration::from_millis(60));
        o.sync(&[]);
        std::thread::sleep(Duration::from_millis(30));
        assert!(o.take_events().is_empty());
        assert!(o.take_changes().is_empty());
        drop(o);
    }

    #[test]
    fn gdi_painting_writes_premultiplied_alpha_only_where_drawn() {
        unsafe {
            let mut token = 0usize;
            let input = GdiplusStartupInput {
                GdiplusVersion: 1,
                DebugEventCallback: 0,
                SuppressBackgroundThread: BOOL(0),
                SuppressExternalCodecs: BOOL(0),
            };
            let mut output: GdiplusStartupOutput = zeroed();
            assert_eq!(GdiplusStartup(&mut token, &input, &mut output), GpOk);
            {
                let renderer = Renderer::new(false).expect("renderer");
                let w = 200i32;
                let h = 200i32;
                let memdc = CreateCompatibleDC(None);
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        biSizeImage: 0,
                        biXPelsPerMeter: 0,
                        biYPelsPerMeter: 0,
                        biClrUsed: 0,
                        biClrImportant: 0,
                    },
                    bmiColors: [Default::default()],
                };
                let mut bits: *mut c_void = null_mut();
                let hbmp = CreateDIBSection(Some(memdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
                    .expect("dib");
                let old = SelectObject(memdc, HGDIOBJ(hbmp.0));
                let items = vec![box_item()];
                let m = overlay_paint::measure_of(&renderer);
                let layout = drawlayer::layout(&items, [0.0, 0.0, 200.0, 200.0], (0.0, 0.0), &m);
                let mut bmp: *mut GpBitmap = null_mut();
                let mut g: *mut GpGraphics = null_mut();
                assert_eq!(
                    GdipCreateBitmapFromScan0(w, h, w * 4, 0xE200B, Some(bits as *const u8), &mut bmp),
                    GpOk
                );
                assert_eq!(GdipGetImageGraphicsContext(bmp as *mut GpImage, &mut g), GpOk);
                overlay_paint::paint(
                    &renderer,
                    g,
                    &items,
                    &layout,
                    None,
                    [0.0, 0.0, 200.0, 200.0],
                    (0.0, 0.0),
                    (0.0, 0.0),
                    Instant::now(),
                );
                let _ = GdipDeleteGraphics(g);
                let _ = GdipDisposeImage(bmp as *mut GpImage);
                let px = std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize);
                let at = |x: i32, y: i32| -> [u8; 4] {
                    let i = ((y * w + x) * 4) as usize;
                    [px[i], px[i + 1], px[i + 2], px[i + 3]]
                };
                // Far from the box nothing was painted.
                assert_eq!(at(5, 5)[3], 0);
                assert_eq!(at(195, 195)[3], 0);
                // The box's top edge carries ink (blue channel of canopy
                // orange is low, alpha is high) and its inside keeps the
                // light fill: some pixel between the edges is translucent.
                let mut inked = 0;
                let mut translucent = 0;
                for y in 0..h {
                    for x in 0..w {
                        let p = at(x, y);
                        if p[3] > 0 {
                            inked += 1;
                            // Premultiplied: no colour channel exceeds alpha.
                            assert!(p[0] as i32 <= p[3] as i32 + 2, "{p:?}");
                            assert!(p[1] as i32 <= p[3] as i32 + 2, "{p:?}");
                            assert!(p[2] as i32 <= p[3] as i32 + 2, "{p:?}");
                        }
                        if p[3] > 0 && p[3] < 128 {
                            translucent += 1;
                        }
                    }
                }
                assert!(inked > 100, "inked={inked}");
                assert!(translucent > 20, "translucent={translucent}");
                let _ = SelectObject(memdc, old);
                let _ = DeleteObject(HGDIOBJ(hbmp.0));
                let _ = DeleteDC(memdc);
            }
            GdiplusShutdown(token);
        }
    }
}
