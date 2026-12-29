//! Where the user types: a field without a frame that lies exactly on the white strip beside the ball. It is an ordinary input field of
//! Windows, so that every input method works in it. It has the focus as long as it is there, and gives it back afterwards. It begins short,
//! gets long once most of that is used, and then gets one line more at a time; the strip around it follows.
use anyhow::{Context, Result};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Controls::{EM_GETFIRSTVISIBLELINE, EM_GETLINECOUNT, EM_LINESCROLL, EM_SETRECTNP};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

/// How many are open. What is typed into it is not the user taking over, and the work does not go on beside it.
static OPEN: AtomicU32 = AtomicU32::new(0);

pub fn is_open() -> bool {
    OPEN.load(Ordering::Relaxed) > 0
}

/// The strip needs this long until there is room for the first letters.
const APPEARS_MS: u32 = 110;
const APPEAR: usize = 1;
/// So much of the short field may be used before it gets long, and so little of it has to be left before it gets short again.
const FULL: f32 = 0.67;
const EMPTY: f32 = 0.45;

/// How much room the text needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub long: bool,
    pub rows: u32,
    /// Height of one line in pixels.
    pub row: i32,
}

/// How wide the text is in pixels, short and long, and how many lines there are before it scrolls.
#[derive(Clone, Copy)]
pub struct Sizes {
    pub short: i32,
    pub long: i32,
    pub rows: u32,
}

impl Sizes {
    fn wide(&self, long: bool) -> i32 {
        if long { self.long } else { self.short }
    }

    /// Whether the text gets the long field. `widest`: its widest line, if nothing was wrapped.
    fn long(&self, widest: i32, several: bool, was: bool) -> bool {
        several || widest as f32 > self.short as f32 * if was { EMPTY } else { FULL }
    }
}

/// What is heard from it.
pub enum Said {
    Room(Room),
    /// Enter was pressed; or None: the user does not want it any more.
    Line(Option<String>),
}

struct Inner {
    edit: HWND,
    letters: HFONT,
    hint: Vec<u16>,
    sizes: Sizes,
    on: Rc<dyn Fn(Said)>,
}

thread_local! {
    static BRUSH: Cell<HBRUSH> = const { Cell::new(HBRUSH(std::ptr::null_mut())) };
    static INNER: RefCell<Option<Rc<Inner>>> = const { RefCell::new(None) };
    static ROOM: Cell<Room> = const { Cell::new(Room { long: false, rows: 1, row: 0 }) };
    /// An input method shows its letters where the hint would be.
    static COMPOSES: Cell<bool> = const { Cell::new(false) };
    static BLANK: Cell<bool> = const { Cell::new(true) };
    /// What the input field of Windows does by itself.
    static USUAL: Cell<WNDPROC> = const { Cell::new(None) };
}

// the borrow is over before anything else is called: Windows calls back into this thread at any time
fn inner() -> Option<Rc<Inner>> {
    INNER.with_borrow(|i| i.clone())
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_CTLCOLOREDIT => {
                let dc = HDC(w.0 as *mut _);
                SetTextColor(dc, COLORREF(0x2D2522));
                SetBkColor(dc, COLORREF(0xFFFFFF));
                LRESULT(BRUSH.get().0 as isize)
            }
            // before it is drawn anew
            WM_COMMAND if (w.0 >> 16) as u32 == EN_UPDATE => {
                if let Some(i) = inner() {
                    fit(&i);
                }
                LRESULT(0)
            }
            WM_TIMER if w.0 == APPEAR => {
                let _ = KillTimer(Some(h), APPEAR);
                let _ = SetLayeredWindowAttributes(h, COLORREF(0), 255, LWA_ALPHA);
                LRESULT(0)
            }
            // the user has turned to something else
            WM_ACTIVATE if w.0 as u32 & 0xFFFF == WA_INACTIVE => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(h, m, w, l),
        }
    }
}

/// The input field, with a hint as long as it is empty. Windows has one of its own only for a single line.
unsafe extern "system" fn edit_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION => {
                COMPOSES.set(m == WM_IME_STARTCOMPOSITION);
                let _ = InvalidateRect(Some(h), None, true);
            }
            WM_MOUSEWHEEL => {
                let lines = if (w.0 >> 16) as i16 > 0 { -1 } else { 1 };
                SendMessageW(h, EM_LINESCROLL, None, Some(LPARAM(lines)));
                return LRESULT(0);
            }
            _ => {}
        }
        let r = CallWindowProcW(USUAL.get(), h, m, w, l);
        if m == WM_PAINT
            && !COMPOSES.get()
            && GetWindowTextLengthW(h) == 0
            && let Some(i) = inner()
        {
            let _ = HideCaret(Some(h));
            let dc = GetDC(Some(h));
            let before = SelectObject(dc, i.letters.into());
            SetTextColor(dc, COLORREF(0x968D8A));
            SetBkMode(dc, TRANSPARENT);
            let _ = TextOutW(dc, 0, 0, &i.hint);
            SelectObject(dc, before);
            ReleaseDC(Some(h), dc);
            let _ = ShowCaret(Some(h));
        }
        r
    }
}

unsafe fn text(edit: HWND) -> String {
    unsafe {
        let mut b = vec![0u16; GetWindowTextLengthW(edit) as usize + 1];
        let n = GetWindowTextW(edit, &mut b);
        String::from_utf16_lossy(&b[..n as usize]).replace("\r\n", "\n")
    }
}

/// Give the text the room it needs now, and say so if that is not what it had.
unsafe fn fit(i: &Inner) {
    unsafe {
        let (now, was) = (text(i.edit), ROOM.get());
        if BLANK.replace(now.is_empty()) != now.is_empty() {
            let _ = InvalidateRect(Some(i.edit), None, true);
        }
        let dc = GetDC(Some(i.edit));
        let before = SelectObject(dc, i.letters.into());
        let wide = |line: &str| {
            let (line, mut s) = (line.encode_utf16().collect::<Vec<_>>(), SIZE::default());
            if !line.is_empty() {
                let _ = GetTextExtentPoint32W(dc, &line, &mut s);
            }
            s.cx
        };
        let widest = now.split('\n').map(wide).max().unwrap_or(0);
        SelectObject(dc, before);
        ReleaseDC(Some(i.edit), dc);
        let long = i.sizes.long(widest, now.contains('\n'), was.long);
        // how many lines there are depends on how wide it is
        if long != was.long {
            place(i, Room { long, ..was });
        }
        let lines = SendMessageW(i.edit, EM_GETLINECOUNT, None, None).0 as u32;
        let room = Room { long, rows: lines.clamp(1, i.sizes.rows), row: was.row };
        if room != was {
            ROOM.set(room);
            place(i, room);
            (i.on)(Said::Room(room));
        }
        // it had scrolled before there was room for the new line
        let first = SendMessageW(i.edit, EM_GETFIRSTVISIBLELINE, None, None).0;
        if lines <= room.rows && first > 0 {
            SendMessageW(i.edit, EM_LINESCROLL, None, Some(LPARAM(-first)));
        }
    }
}

unsafe fn place(i: &Inner, r: Room) {
    let (w, h) = (i.sizes.wide(r.long), r.rows as i32 * r.row);
    unsafe {
        let _ = SetWindowPos(i.edit, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        // no margins
        let all = RECT { left: 0, top: 0, right: w, bottom: h };
        SendMessageW(i.edit, EM_SETRECTNP, None, Some(LPARAM(&raw const all as isize)));
    }
}

/// The open field. It goes when this goes.
pub struct TypeBox {
    thread: u32,
    window: isize,
    at: Cell<[i32; 4]>,
}

impl TypeBox {
    /// What is to be seen of it now: x0, y0, x1, y1 on the desktop.
    pub fn show(&self, area: [i32; 4]) {
        if self.at.replace(area) != area {
            let [x0, y0, x1, y1] = area;
            // it belongs to another thread, and nobody waits for that one
            let _ = unsafe { SetWindowPos(HWND(self.window as *mut _), None, x0, y0, (x1 - x0).max(1), (y1 - y0).max(1), SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS) };
        }
    }
}

impl Drop for TypeBox {
    fn drop(&mut self) {
        let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
    }
}

/// `at`: its top left corner on the desktop. `font`: in pixels. `hint` is there until something is typed.
pub fn open(at: (i32, i32), sizes: Sizes, font: f32, hint: &str, on: impl Fn(Said) + Send + 'static) -> Result<(TypeBox, Room)> {
    let (tx, rx) = std::sync::mpsc::channel();
    let hint = hint.encode_utf16().collect();
    std::thread::spawn(move || {
        let before = unsafe { GetForegroundWindow() };
        let on: Rc<dyn Fn(Said)> = Rc::new(on);
        let made = unsafe { make(at, sizes, font, hint, on.clone()) };
        let ok = made.as_ref().map(|h| (TypeBox { thread: unsafe { GetCurrentThreadId() }, window: h.0 as isize, at: Cell::default() }, ROOM.get())).map_err(|e| anyhow::anyhow!("{e:#}"));
        if made.is_ok() {
            OPEN.fetch_add(1, Ordering::Relaxed);
        }
        let _ = tx.send(ok);
        let (Ok(hwnd), Some(i)) = (made, inner()) else { return };
        let line = unsafe {
            // only now, when the ball does not wait for us any more: where Windows refuses the focus, it takes two seconds to say so
            focus(hwnd, i.edit);
            serve(i.edit)
        };
        unsafe {
            // only if nobody else has taken it in the meantime
            if GetForegroundWindow() == hwnd && !before.is_invalid() {
                let _ = SetForegroundWindow(before);
            }
            INNER.set(None);
            let _ = DestroyWindow(hwnd);
            let _ = DeleteObject(i.letters.into());
            let _ = DeleteObject(BRUSH.take().into());
        }
        OPEN.fetch_sub(1, Ordering::Relaxed);
        on(Said::Line(line));
    });
    rx.recv().context("输入框的线程退出")?
}

unsafe fn make((x, y): (i32, i32), sizes: Sizes, font: f32, hint: Vec<u16>, on: Rc<dyn Fn(Said)>) -> Result<HWND> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let class = w!("sayhand line");
        let brush = CreateSolidBrush(COLORREF(0xFFFFFF));
        // registering twice is harmless
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: class, hbrBackground: HBRUSH(GetStockObject(WHITE_BRUSH).0), hCursor: LoadCursorW(None, IDC_IBEAM)?, ..Default::default() });
        let letters = CreateFontW(-(font.round() as i32), 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Microsoft YaHei UI"));
        let row = {
            let (dc, mut m) = (GetDC(None), TEXTMETRICW::default());
            let before = SelectObject(dc, letters.into());
            let _ = GetTextMetricsW(dc, &mut m);
            SelectObject(dc, before);
            ReleaseDC(None, dc);
            m.tmHeight.max(1)
        };
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED;
        let hwnd = match CreateWindowExW(ex, class, w!("SayHand"), WS_POPUP | WS_CLIPCHILDREN, x, y, sizes.short, row, None, None, Some(module.into()), None) {
            Ok(h) => h,
            Err(e) => {
                let _ = DeleteObject(letters.into());
                let _ = DeleteObject(brush.into());
                return Err(e.into());
            }
        };
        // the model never sees what is only for us
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        if let Err(e) = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA) {
            let _ = DestroyWindow(hwnd);
            let _ = DeleteObject(letters.into());
            let _ = DeleteObject(brush.into());
            return Err(e.into());
        }
        let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32);
        let edit = match CreateWindowExW(WINDOW_EX_STYLE(0), w!("EDIT"), None, style, 0, 0, sizes.short, row, Some(hwnd), None, Some(module.into()), None) {
            Ok(e) => e,
            Err(e) => {
                let _ = DestroyWindow(hwnd);
                let _ = DeleteObject(letters.into());
                let _ = DeleteObject(brush.into());
                return Err(e.into());
            }
        };
        BRUSH.set(brush);
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(letters.0 as usize)), Some(LPARAM(0)));
        let usual = SetWindowLongPtrW(edit, GWLP_WNDPROC, edit_proc as *const () as isize);
        USUAL.set(std::mem::transmute::<isize, WNDPROC>(usual));
        let i = Rc::new(Inner { edit, letters, hint, sizes, on });
        ROOM.set(Room { long: false, rows: 1, row });
        place(&i, ROOM.get());
        INNER.set(Some(i));
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), APPEAR, APPEARS_MS, None);
        Ok(hwnd)
    }
}

unsafe fn focus(hwnd: HWND, edit: HWND) {
    unsafe {
        // Windows gives the focus only to whoever has had the last input
        SendInput(&[INPUT { r#type: INPUT_MOUSE, ..Default::default() }], size_of::<INPUT>() as i32);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(edit));
    }
}

/// Until Enter or Esc is pressed, or the window is told to go. Enter together with Shift begins a new line.
unsafe fn serve(edit: HWND) -> Option<String> {
    let mut m = MSG::default();
    unsafe {
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            // while an input method is at work it gets these keys, and they come under another name
            if m.message == WM_KEYDOWN && m.hwnd == edit {
                match VIRTUAL_KEY(m.wParam.0 as u16) {
                    VK_ESCAPE => return None,
                    VK_RETURN if GetKeyState(VK_SHIFT.0 as i32) >= 0 => {
                        let line = text(edit).trim().to_string();
                        if !line.is_empty() {
                            return Some(line);
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_gets_long_in_time_and_does_not_flutter() {
        let s = Sizes { short: 112, long: 290, rows: 5 };
        assert!(!s.long(74, false, false) && s.long(76, false, false), "two thirds");
        assert!(s.long(60, false, true) && !s.long(49, false, true), "taking one letter back changes nothing");
        assert!(s.long(10, true, false), "two lines are never narrow");
        assert_eq!((s.wide(false), s.wide(true)), (112, 290));
    }
}
