//! The Win32 types, constants and functions the Windows backend uses,
//! declared by hand from the Windows SDK headers.

#![allow(non_snake_case, non_camel_case_types, clippy::upper_case_acronyms, dead_code)]

use std::ffi::c_void;
use std::ptr::{null, null_mut};

pub type HWND = isize;
pub type HANDLE = isize;
pub type HINSTANCE = isize;
pub type HDC = isize;
pub type HBITMAP = isize;
pub type HGDIOBJ = isize;
pub type HBRUSH = isize;
pub type HCURSOR = isize;
pub type HICON = isize;
pub type HIMC = isize;
pub type HGLOBAL = isize;
pub type HMONITOR = isize;
pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type BOOL = i32;
pub type WNDPROC = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
pub struct WNDCLASSEXW {
    pub cbSize: u32,
    pub style: u32,
    pub lpfnWndProc: WNDPROC,
    pub cbClsExtra: i32,
    pub cbWndExtra: i32,
    pub hInstance: HINSTANCE,
    pub hIcon: HICON,
    pub hCursor: HCURSOR,
    pub hbrBackground: HBRUSH,
    pub lpszMenuName: *const u16,
    pub lpszClassName: *const u16,
    pub hIconSm: HICON,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MSG {
    pub hwnd: HWND,
    pub message: u32,
    pub wParam: WPARAM,
    pub lParam: LPARAM,
    pub time: u32,
    pub pt: POINT,
    pub lPrivate: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct PAINTSTRUCT {
    pub hdc: HDC,
    pub fErase: BOOL,
    pub rcPaint: RECT,
    pub fRestore: BOOL,
    pub fIncUpdate: BOOL,
    pub rgbReserved: [u8; 32],
}

#[repr(C)]
#[derive(Default)]
pub struct BITMAPINFOHEADER {
    pub biSize: u32,
    pub biWidth: i32,
    pub biHeight: i32,
    pub biPlanes: u16,
    pub biBitCount: u16,
    pub biCompression: u32,
    pub biSizeImage: u32,
    pub biXPelsPerMeter: i32,
    pub biYPelsPerMeter: i32,
    pub biClrUsed: u32,
    pub biClrImportant: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct BITMAPINFO {
    pub bmiHeader: BITMAPINFOHEADER,
    pub bmiColors: [u32; 1],
}

#[repr(C)]
pub struct MINMAXINFO {
    pub ptReserved: POINT,
    pub ptMaxSize: POINT,
    pub ptMaxPosition: POINT,
    pub ptMinTrackSize: POINT,
    pub ptMaxTrackSize: POINT,
}

#[repr(C)]
pub struct TRACKMOUSEEVENT {
    pub cbSize: u32,
    pub dwFlags: u32,
    pub hwndTrack: HWND,
    pub dwHoverTime: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct MONITORINFO {
    pub cbSize: u32,
    pub rcMonitor: RECT,
    pub rcWork: RECT,
    pub dwFlags: u32,
}

#[repr(C)]
pub struct NCCALCSIZE_PARAMS {
    pub rgrc: [RECT; 3],
    pub lppos: *mut c_void,
}

#[repr(C)]
#[derive(Default)]
pub struct COMPOSITIONFORM {
    pub dwStyle: u32,
    pub ptCurrentPos: POINT,
    pub rcArea: RECT,
}

#[repr(C)]
#[derive(Default)]
pub struct CANDIDATEFORM {
    pub dwIndex: u32,
    pub dwStyle: u32,
    pub ptCurrentPos: POINT,
    pub rcArea: RECT,
}

// Window messages.
pub const WM_DESTROY: u32 = 0x0002;
pub const WM_SIZE: u32 = 0x0005;
pub const WM_SETFOCUS: u32 = 0x0007;
pub const WM_KILLFOCUS: u32 = 0x0008;
pub const WM_PAINT: u32 = 0x000F;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_QUIT: u32 = 0x0012;
pub const WM_ERASEBKGND: u32 = 0x0014;
pub const WM_SETCURSOR: u32 = 0x0020;
pub const WM_GETMINMAXINFO: u32 = 0x0024;
pub const WM_GETOBJECT: u32 = 0x003D;
pub const WM_NCCALCSIZE: u32 = 0x0083;
pub const WM_NCLBUTTONDOWN: u32 = 0x00A1;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_DEADCHAR: u32 = 0x0103;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const WM_SYSCHAR: u32 = 0x0106;
pub const WM_SYSDEADCHAR: u32 = 0x0107;
pub const WM_IME_STARTCOMPOSITION: u32 = 0x010D;
pub const WM_IME_ENDCOMPOSITION: u32 = 0x010E;
pub const WM_IME_COMPOSITION: u32 = 0x010F;
pub const WM_TIMER: u32 = 0x0113;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MBUTTONDOWN: u32 = 0x0207;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_XBUTTONDOWN: u32 = 0x020B;
pub const WM_XBUTTONUP: u32 = 0x020C;
pub const WM_MOUSEHWHEEL: u32 = 0x020E;
pub const WM_ENTERSIZEMOVE: u32 = 0x0231;
pub const WM_EXITSIZEMOVE: u32 = 0x0232;
pub const WM_IME_SETCONTEXT: u32 = 0x0281;
pub const WM_IME_CHAR: u32 = 0x0286;
pub const WM_MOUSELEAVE: u32 = 0x02A3;
pub const WM_DPICHANGED: u32 = 0x02E0;
pub const WM_APP: u32 = 0x8000;

// Window styles and creation.
pub const WS_POPUP: u32 = 0x8000_0000;
pub const WS_SYSMENU: u32 = 0x0008_0000;
pub const WS_THICKFRAME: u32 = 0x0004_0000;
pub const WS_MINIMIZEBOX: u32 = 0x0002_0000;
pub const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
pub const CW_USEDEFAULT: i32 = 0x8000_0000_u32 as i32;
pub const HWND_MESSAGE: HWND = -3;
pub const SW_HIDE: i32 = 0;
pub const SW_SHOWMAXIMIZED: i32 = 3;
pub const SW_MAXIMIZE: i32 = 3;
pub const SW_SHOW: i32 = 5;
pub const SW_MINIMIZE: i32 = 6;
pub const SW_RESTORE: i32 = 9;
pub const SIZE_MINIMIZED: usize = 1;
pub const SIZE_MAXIMIZED: usize = 2;
pub const SWP_NOSIZE: u32 = 0x1;
pub const SWP_NOMOVE: u32 = 0x2;
pub const SWP_NOZORDER: u32 = 0x4;
pub const SWP_NOACTIVATE: u32 = 0x10;
pub const SWP_FRAMECHANGED: u32 = 0x20;
pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;
pub const MONITOR_DEFAULTTONEAREST: u32 = 2;
pub const COLOR_WINDOW: i32 = 5;

// Messages and input.
pub const PM_REMOVE: u32 = 1;
pub const QS_ALLINPUT: u32 = 0x04FF;
pub const MWMO_INPUTAVAILABLE: u32 = 0x4;
pub const INFINITE: u32 = 0xFFFF_FFFF;
pub const MK_LBUTTON: usize = 0x1;
pub const VK_LBUTTON: i32 = 0x01;
pub const VK_RBUTTON: i32 = 0x02;
pub const SM_SWAPBUTTON: i32 = 23;
pub const MK_RBUTTON: usize = 0x2;
pub const MK_MBUTTON: usize = 0x10;
pub const MK_XBUTTON1: usize = 0x20;
pub const MK_XBUTTON2: usize = 0x40;
pub const TME_LEAVE: u32 = 0x2;
pub const HTCLIENT: isize = 1;
pub const HTCAPTION: usize = 2;
pub const WHEEL_DELTA: f32 = 120.0;

// Virtual keys.
pub const VK_BACK: u32 = 0x08;
pub const VK_TAB: u32 = 0x09;
pub const VK_RETURN: u32 = 0x0D;
pub const VK_SHIFT: i32 = 0x10;
pub const VK_CONTROL: i32 = 0x11;
pub const VK_MENU: i32 = 0x12;
pub const VK_CAPITAL: u32 = 0x14;
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_SPACE: u32 = 0x20;
pub const VK_PRIOR: u32 = 0x21;
pub const VK_NEXT: u32 = 0x22;
pub const VK_END: u32 = 0x23;
pub const VK_HOME: u32 = 0x24;
pub const VK_LEFT: u32 = 0x25;
pub const VK_UP: u32 = 0x26;
pub const VK_RIGHT: u32 = 0x27;
pub const VK_DOWN: u32 = 0x28;
pub const VK_INSERT: u32 = 0x2D;
pub const VK_DELETE: u32 = 0x2E;
pub const VK_LWIN: i32 = 0x5B;
pub const VK_RWIN: i32 = 0x5C;
pub const VK_APPS: u32 = 0x5D;
pub const VK_F1: u32 = 0x70;
pub const VK_F4: u32 = 0x73;
pub const VK_F24: u32 = 0x87;
pub const VK_LSHIFT: u32 = 0xA0;
pub const VK_RSHIFT: u32 = 0xA1;
pub const VK_LCONTROL: u32 = 0xA2;
pub const VK_RCONTROL: u32 = 0xA3;
pub const VK_LMENU: u32 = 0xA4;
pub const VK_RMENU: u32 = 0xA5;
pub const VK_PROCESSKEY: u32 = 0xE5;
pub const VK_PACKET: u32 = 0xE7;
pub const MAPVK_VK_TO_CHAR: u32 = 2;

// Cursors.
pub const IDC_ARROW: usize = 32512;
pub const IDC_IBEAM: usize = 32513;
pub const IDC_WAIT: usize = 32514;
pub const IDC_CROSS: usize = 32515;
pub const IDC_SIZENWSE: usize = 32642;
pub const IDC_SIZENESW: usize = 32643;
pub const IDC_SIZEWE: usize = 32644;
pub const IDC_SIZENS: usize = 32645;
pub const IDC_SIZEALL: usize = 32646;
pub const IDC_NO: usize = 32648;
pub const IDC_HAND: usize = 32649;
pub const IDI_APPLICATION: usize = 32512;

// Clipboard and memory.
pub const CF_UNICODETEXT: u32 = 13;
pub const CF_HDROP: u32 = 15;
pub const GMEM_MOVEABLE: u32 = 0x2;

// GDI.
pub const BI_RGB: u32 = 0;
pub const DIB_RGB_COLORS: u32 = 0;
pub const SRCCOPY: u32 = 0x00CC_0020;

// Input methods.
pub const GCS_COMPSTR: u32 = 0x0008;
pub const GCS_CURSORPOS: u32 = 0x0080;
pub const GCS_RESULTSTR: u32 = 0x0800;
pub const CFS_POINT: u32 = 0x0002;
pub const CFS_EXCLUDE: u32 = 0x0080;
pub const ISC_SHOWUICOMPOSITIONWINDOW: isize = 0x8000_0000;
pub const NI_COMPOSITIONSTR: u32 = 0x0015;
pub const CPS_CANCEL: u32 = 0x0004;
pub const IACE_DEFAULT: u32 = 0x0010;

#[link(name = "user32")]
unsafe extern "system" {
    pub fn RegisterClassExW(c: *const WNDCLASSEXW) -> u16;
    pub fn CreateWindowExW(ex: u32, class: *const u16, title: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: HWND, menu: isize, inst: HINSTANCE, param: *mut c_void) -> HWND;
    pub fn DestroyWindow(h: HWND) -> BOOL;
    pub fn DefWindowProcW(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
    pub fn ShowWindow(h: HWND, cmd: i32) -> BOOL;
    pub fn SetWindowTextW(h: HWND, s: *const u16) -> BOOL;
    pub fn GetClientRect(h: HWND, r: *mut RECT) -> BOOL;
    pub fn ClientToScreen(h: HWND, p: *mut POINT) -> BOOL;
    pub fn ScreenToClient(h: HWND, p: *mut POINT) -> BOOL;
    pub fn SetWindowPos(h: HWND, after: HWND, x: i32, y: i32, w: i32, cy: i32, flags: u32) -> BOOL;
    pub fn AdjustWindowRectExForDpi(r: *mut RECT, style: u32, menu: BOOL, ex: u32, dpi: u32) -> BOOL;
    pub fn GetDpiForWindow(h: HWND) -> u32;
    pub fn GetDpiForSystem() -> u32;
    pub fn AttachThreadInput(from: u32, to: u32, attach: BOOL) -> BOOL;
    pub fn SetProcessDpiAwarenessContext(c: isize) -> BOOL;
    pub fn MonitorFromRect(r: *const RECT, flags: u32) -> HMONITOR;
    pub fn GetMonitorInfoW(m: HMONITOR, info: *mut MONITORINFO) -> BOOL;
    pub fn PeekMessageW(m: *mut MSG, h: HWND, min: u32, max: u32, remove: u32) -> BOOL;
    pub fn TranslateMessage(m: *const MSG) -> BOOL;
    pub fn DispatchMessageW(m: *const MSG) -> LRESULT;
    pub fn MsgWaitForMultipleObjectsEx(n: u32, handles: *const HANDLE, ms: u32, wake: u32, flags: u32) -> u32;
    pub fn PostMessageW(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> BOOL;
    pub fn SendMessageW(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT;
    pub fn BeginPaint(h: HWND, ps: *mut PAINTSTRUCT) -> HDC;
    pub fn EndPaint(h: HWND, ps: *const PAINTSTRUCT) -> BOOL;
    pub fn GetDC(h: HWND) -> HDC;
    pub fn ReleaseDC(h: HWND, dc: HDC) -> i32;
    pub fn FillRect(dc: HDC, r: *const RECT, b: HBRUSH) -> i32;
    pub fn GetSysColorBrush(i: i32) -> HBRUSH;
    pub fn SetCursor(c: HCURSOR) -> HCURSOR;
    pub fn LoadCursorW(inst: HINSTANCE, name: usize) -> HCURSOR;
    pub fn LoadIconW(inst: HINSTANCE, name: usize) -> HICON;
    pub fn SetCapture(h: HWND) -> HWND;
    pub fn ReleaseCapture() -> BOOL;
    pub fn GetCapture() -> HWND;
    pub fn TrackMouseEvent(t: *mut TRACKMOUSEEVENT) -> BOOL;
    pub fn GetKeyState(vk: i32) -> i16;
    pub fn GetAsyncKeyState(vk: i32) -> i16;
    pub fn GetSystemMetrics(index: i32) -> i32;
    pub fn MapVirtualKeyW(code: u32, kind: u32) -> u32;
    pub fn IsZoomed(h: HWND) -> BOOL;
    pub fn GetCursorPos(p: *mut POINT) -> BOOL;
    pub fn OpenClipboard(h: HWND) -> BOOL;
    pub fn CloseClipboard() -> BOOL;
    pub fn EmptyClipboard() -> BOOL;
    pub fn SetClipboardData(format: u32, mem: HANDLE) -> HANDLE;
    pub fn GetClipboardData(format: u32) -> HANDLE;
    pub fn IsClipboardFormatAvailable(format: u32) -> BOOL;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn GetCurrentThreadId() -> u32;
    pub fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    pub fn GlobalAlloc(flags: u32, bytes: usize) -> HGLOBAL;
    pub fn GlobalLock(m: HGLOBAL) -> *mut c_void;
    pub fn GlobalUnlock(m: HGLOBAL) -> BOOL;
    pub fn GlobalSize(m: HGLOBAL) -> usize;
    pub fn GlobalFree(m: HGLOBAL) -> HGLOBAL;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    pub fn CreateCompatibleDC(dc: HDC) -> HDC;
    pub fn CreateDIBSection(dc: HDC, bmi: *const BITMAPINFO, usage: u32, bits: *mut *mut c_void, section: HANDLE, offset: u32) -> HBITMAP;
    pub fn SelectObject(dc: HDC, o: HGDIOBJ) -> HGDIOBJ;
    pub fn DeleteObject(o: HGDIOBJ) -> BOOL;
    pub fn DeleteDC(dc: HDC) -> BOOL;
    pub fn BitBlt(dst: HDC, x: i32, y: i32, w: i32, h: i32, src: HDC, sx: i32, sy: i32, rop: u32) -> BOOL;
    pub fn GdiFlush() -> BOOL;
}

#[link(name = "imm32")]
unsafe extern "system" {
    pub fn ImmGetContext(h: HWND) -> HIMC;
    pub fn ImmReleaseContext(h: HWND, c: HIMC) -> BOOL;
    pub fn ImmGetCompositionStringW(c: HIMC, index: u32, buf: *mut c_void, len: u32) -> i32;
    pub fn ImmSetCompositionWindow(c: HIMC, f: *const COMPOSITIONFORM) -> BOOL;
    pub fn ImmSetCandidateWindow(c: HIMC, f: *const CANDIDATEFORM) -> BOOL;
    pub fn ImmNotifyIME(c: HIMC, action: u32, index: u32, value: u32) -> BOOL;
    pub fn ImmAssociateContextEx(h: HWND, c: HIMC, flags: u32) -> BOOL;
}

/// Win32 calls whose arguments are all plain values (handles, numbers,
/// resource ids): Windows checks each handle and fails on a bad one, so
/// calling them cannot touch memory the program does not own.
macro_rules! value_calls {
    ($($(#[$m:meta])* fn $name:ident($($a:ident: $t:ty),*) -> $r:ty = $ffi:ident;)*) => {
        $(
            $(#[$m])*
            #[allow(clippy::too_many_arguments)]
            pub fn $name($($a: $t),*) -> $r {
                // SAFETY: only values are passed (see above).
                unsafe { $ffi($($a),*) }
            }
        )*
    };
}

value_calls! {
    fn destroy_window(h: HWND) -> BOOL = DestroyWindow;
    fn show_window(h: HWND, cmd: i32) -> BOOL = ShowWindow;
    fn set_window_pos(h: HWND, after: HWND, x: i32, y: i32, w: i32, cy: i32, flags: u32) -> BOOL = SetWindowPos;
    fn dpi_for_window(h: HWND) -> u32 = GetDpiForWindow;
    fn dpi_for_system() -> u32 = GetDpiForSystem;
    fn set_dpi_awareness(c: isize) -> BOOL = SetProcessDpiAwarenessContext;
    fn attach_thread_input(from: u32, to: u32, attach: BOOL) -> BOOL = AttachThreadInput;
    fn current_thread_id() -> u32 = GetCurrentThreadId;
    /// Only for messages whose `lParam` is not a pointer (system messages
    /// that carry one are refused when posted).
    fn post_message(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> BOOL = PostMessageW;
    fn set_cursor(c: HCURSOR) -> HCURSOR = SetCursor;
    fn set_capture(h: HWND) -> HWND = SetCapture;
    fn release_capture() -> BOOL = ReleaseCapture;
    fn key_state(vk: i32) -> i16 = GetKeyState;
    fn async_key_state(vk: i32) -> i16 = GetAsyncKeyState;
    fn system_metric(index: i32) -> i32 = GetSystemMetrics;
    fn map_virtual_key(code: u32, kind: u32) -> u32 = MapVirtualKeyW;
    fn is_zoomed(h: HWND) -> BOOL = IsZoomed;
    fn get_dc(h: HWND) -> HDC = GetDC;
    fn release_dc(h: HWND, dc: HDC) -> i32 = ReleaseDC;
    fn sys_color_brush(i: i32) -> HBRUSH = GetSysColorBrush;
    fn open_clipboard(h: HWND) -> BOOL = OpenClipboard;
    fn close_clipboard() -> BOOL = CloseClipboard;
    fn empty_clipboard() -> BOOL = EmptyClipboard;
    /// The clipboard takes ownership of `mem` when this succeeds.
    fn set_clipboard_data(format: u32, mem: HANDLE) -> HANDLE = SetClipboardData;
    fn clipboard_data(format: u32) -> HANDLE = GetClipboardData;
    fn clipboard_has(format: u32) -> BOOL = IsClipboardFormatAvailable;
    fn global_alloc(flags: u32, bytes: usize) -> HGLOBAL = GlobalAlloc;
    /// The memory's address, locked in place until `global_unlock`.
    fn global_lock(m: HGLOBAL) -> *mut c_void = GlobalLock;
    fn global_unlock(m: HGLOBAL) -> BOOL = GlobalUnlock;
    fn global_size(m: HGLOBAL) -> usize = GlobalSize;
    fn global_free(m: HGLOBAL) -> HGLOBAL = GlobalFree;
    fn create_compatible_dc(dc: HDC) -> HDC = CreateCompatibleDC;
    fn select_object(dc: HDC, o: HGDIOBJ) -> HGDIOBJ = SelectObject;
    fn delete_object(o: HGDIOBJ) -> BOOL = DeleteObject;
    fn delete_dc(dc: HDC) -> BOOL = DeleteDC;
    fn bit_blt(dst: HDC, x: i32, y: i32, w: i32, h: i32, src: HDC, sx: i32, sy: i32, rop: u32) -> BOOL = BitBlt;
    fn imm_get_context(h: HWND) -> HIMC = ImmGetContext;
    fn imm_release_context(h: HWND, c: HIMC) -> BOOL = ImmReleaseContext;
    fn imm_notify(c: HIMC, action: u32, index: u32, value: u32) -> BOOL = ImmNotifyIME;
    fn imm_associate(h: HWND, c: HIMC, flags: u32) -> BOOL = ImmAssociateContextEx;
}

/// A system cursor, by its resource number (`IDC_*`).
pub fn system_cursor(id: usize) -> HCURSOR {
    // SAFETY: a number below 65536 in place of the name is a resource id
    // (MAKEINTRESOURCE); no memory is read.
    unsafe { LoadCursorW(0, id) }
}

/// A system icon, by its resource number (`IDI_*`).
pub fn system_icon(id: usize) -> HICON {
    // SAFETY: as for `system_cursor`.
    unsafe { LoadIconW(0, id) }
}

/// The program's own module.
pub fn module_handle() -> HINSTANCE {
    // SAFETY: a null name asks for the executable's module.
    unsafe { GetModuleHandleW(null()) }
}

pub fn client_rect(h: HWND) -> RECT {
    let mut r = RECT::default();
    // SAFETY: `r` is a live RECT for the call to fill.
    unsafe { GetClientRect(h, &mut r) };
    r
}

pub fn client_to_screen(h: HWND, p: POINT) -> POINT {
    let mut p = p;
    // SAFETY: `p` is a live POINT for the call to update.
    unsafe { ClientToScreen(h, &mut p) };
    p
}

pub fn screen_to_client(h: HWND, p: POINT) -> POINT {
    let mut p = p;
    // SAFETY: `p` is a live POINT for the call to update.
    unsafe { ScreenToClient(h, &mut p) };
    p
}

pub fn cursor_pos() -> POINT {
    let mut p = POINT::default();
    // SAFETY: `p` is a live POINT for the call to fill.
    unsafe { GetCursorPos(&mut p) };
    p
}

/// The window rectangle whose client area is `r`.
pub fn adjust_window_rect(r: RECT, style: u32, ex: u32, dpi: u32) -> RECT {
    let mut r = r;
    // SAFETY: `r` is a live RECT for the call to update.
    unsafe { AdjustWindowRectExForDpi(&mut r, style, 0, ex, dpi) };
    r
}

/// The work area (the monitor less task bars) of the monitor nearest `r`.
pub fn work_area(r: &RECT) -> Option<RECT> {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: `r` and `mi` are live for the calls; `cbSize` is set.
    let ok = unsafe { GetMonitorInfoW(MonitorFromRect(r, MONITOR_DEFAULTTONEAREST), &mut mi) };
    (ok != 0).then_some(mi.rcWork)
}

/// Ask for `WM_MOUSELEAVE` when the pointer leaves `h`.
pub fn track_leave(h: HWND) {
    let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 };
    // SAFETY: `t` is live for the call, with `cbSize` set.
    unsafe { TrackMouseEvent(&mut t) };
}

/// Take a waiting message for `h` (0: any window of the thread) in
/// `min..=max` (0, 0: any).
pub fn peek_message(h: HWND, min: u32, max: u32) -> Option<MSG> {
    let mut m = MSG::default();
    // SAFETY: `m` is a live MSG for the call to fill.
    (unsafe { PeekMessageW(&mut m, h, min, max, PM_REMOVE) } != 0).then_some(m)
}

/// Translate keys to characters and run the window procedure for `m`.
pub fn dispatch(m: &MSG) {
    // SAFETY: `m` is a message Windows gave the thread.
    unsafe {
        TranslateMessage(m);
        DispatchMessageW(m);
    }
}

/// Wait until a message arrives or `ms` milliseconds pass.
pub fn wait_for_messages(ms: u32) {
    // SAFETY: no handles are waited on, so the null array is not read.
    unsafe { MsgWaitForMultipleObjectsEx(0, null(), ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
}

pub fn set_window_text(h: HWND, s: &str) {
    let w = wide(s);
    // SAFETY: `w` is NUL-terminated and lives for the call.
    unsafe { SetWindowTextW(h, w.as_ptr()) };
}

pub fn fill_rect(dc: HDC, r: &RECT, b: HBRUSH) {
    // SAFETY: `r` is live for the call.
    unsafe { FillRect(dc, r, b) };
}

pub fn begin_paint(h: HWND) -> (HDC, PAINTSTRUCT) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: `ps` is a live PAINTSTRUCT for the call to fill.
    let dc = unsafe { BeginPaint(h, &mut ps) };
    (dc, ps)
}

pub fn end_paint(h: HWND, ps: &PAINTSTRUCT) {
    // SAFETY: `ps` is the PAINTSTRUCT `begin_paint` filled.
    unsafe { EndPaint(h, ps) };
}

/// A string the input method is composing or has finished (`GCS_*`).
pub fn composition_string(c: HIMC, kind: u32) -> String {
    // SAFETY: with a null buffer and length 0 the call only reports the
    // size in bytes.
    let n = unsafe { ImmGetCompositionStringW(c, kind, null_mut(), 0) };
    if n <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; n as usize / 2];
    // SAFETY: `buf` holds `n` bytes, the length passed.
    unsafe { ImmGetCompositionStringW(c, kind, buf.as_mut_ptr().cast(), (buf.len() * 2) as u32) };
    String::from_utf16_lossy(&buf)
}

/// The caret in the composition string, in UTF-16 code units.
pub fn composition_cursor(c: HIMC) -> usize {
    // SAFETY: GCS_CURSORPOS returns the position; nothing is written.
    unsafe { ImmGetCompositionStringW(c, GCS_CURSORPOS, null_mut(), 0) }.max(0) as usize
}

pub fn imm_set_composition_window(c: HIMC, f: &COMPOSITIONFORM) {
    // SAFETY: `f` is live for the call.
    unsafe { ImmSetCompositionWindow(c, f) };
}

pub fn imm_set_candidate_window(c: HIMC, f: &CANDIDATEFORM) {
    // SAFETY: `f` is live for the call.
    unsafe { ImmSetCandidateWindow(c, f) };
}

/// Movable global memory holding a copy of `data`, or 0 when there is no
/// memory.
pub fn global_copy<T: Copy>(data: &[T]) -> HGLOBAL {
    let bytes = size_of_val(data);
    let mem = global_alloc(GMEM_MOVEABLE, bytes.max(1));
    let p = if mem != 0 { global_lock(mem) } else { null_mut() };
    if p.is_null() {
        if mem != 0 {
            global_free(mem);
        }
        return 0;
    }
    // SAFETY: `mem` holds at least `bytes` bytes and is locked at `p`.
    unsafe { std::ptr::copy_nonoverlapping(data.as_ptr().cast::<u8>(), p.cast::<u8>(), bytes) };
    global_unlock(mem);
    mem
}

/// The UTF-16 units in global memory, up to the first NUL.
pub fn global_units(mem: HGLOBAL) -> Option<Vec<u16>> {
    let p = if mem != 0 { global_lock(mem) as *const u16 } else { null() };
    if p.is_null() {
        return None;
    }
    // SAFETY: the memory is locked at `p` and holds `global_size` bytes.
    let units = unsafe { std::slice::from_raw_parts(p, global_size(mem) / 2) };
    let n = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    let out = units[..n].to_vec();
    global_unlock(mem);
    Some(out)
}

/// `s` as a NUL-terminated UTF-16 string.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn loword(v: usize) -> u16 {
    v as u16
}

pub fn hiword(v: usize) -> u16 {
    (v >> 16) as u16
}

/// The signed x and y packed in a mouse message's `lParam`.
pub fn point_of(lp: LPARAM) -> (i32, i32) {
    (lp as u16 as i16 as i32, (lp >> 16) as u16 as i16 as i32)
}
