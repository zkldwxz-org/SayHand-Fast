//! The settings window: an ordinary window of Windows, and in it the page assets/settings.html, shown by WebView2. The page is part of the
//! program, so it opens without the network. Everything here lives on a thread of its own that ends with the window, and with it goes all the
//! memory the page needed.
//! The library for WebView2 uses an older version of the windows crate. Only this file knows both.
use crate::accounts::Who;
use crate::app::App;
use crate::audio::{self, AudioEv, Source};
use crate::overlay::scaling;
use crate::ui::t;
use crate::{chatgpt, keys, level_meter, prompts, tray};
use anyhow::{Context, Result, anyhow};
use base64::Engine;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{CoTaskMemPWSTR, CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler, NavigationStartingEventHandler, NewWindowRequestedEventHandler, WebMessageReceivedEventHandler, take_pwstr};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{ClientToScreen, CreateSolidBrush, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
use windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, w};
use windows62::Win32::Foundation::{E_POINTER, HWND as OldHwnd, RECT as OldRect};
use windows62::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows62::core::{Interface, PCWSTR as OldPcwstr, PWSTR as OldPwstr};

/// Inside, in pixels at 100 % scaling and with text of the usual size.
const SIZE: (f32, f32) = (440.0, 672.0);
/// Where the ball is on the last page of the first steps: its middle, and how wide its picture is. The same numbers stand in the page.
const BALL: ((f32, f32), f32) = ((220.0, 226.0), 264.0);
/// Colors as Windows wants them: blue, green, red.
const PAGE: u32 = 0xFDFCFC;
const TITLE: u32 = 0x716764;

/// Something for the page has arrived from another thread.
const NEWS: u32 = WM_APP + 1;
/// A key was pressed while the user is looking for one to hold; and somebody wants to see another page.
const GRABBED: u32 = WM_APP + 2;
const GO: u32 = WM_APP + 3;
/// If the page is not there by then, the window is shown without it.
const LATE: usize = 1;
const LATE_MS: u32 = 1500;

const HTML: &str = include_str!("../assets/settings.html");

pub fn is_open() -> bool {
    OPEN.load(Ordering::SeqCst) != 0
}

/// The one that is open; 0: none, -1: it is just being made.
static OPEN: AtomicIsize = AtomicIsize::new(0);
/// Set if `close()` arrived while the window was still being created (`OPEN == -1`).
static CLOSE_PENDING: AtomicBool = AtomicBool::new(false);

/// The page that is wanted: "account", "speak", or "" for the first one.
static WANTED: Mutex<&str> = Mutex::new("");

/// Show it, or bring it to the front.
pub fn open(app: Arc<App>, page: &'static str) {
    *WANTED.lock().unwrap_or_else(|e| e.into_inner()) = page;
    match OPEN.compare_exchange(0, -1, Ordering::SeqCst, Ordering::SeqCst) {
        Ok(_) => {
            CLOSE_PENDING.store(false, Ordering::SeqCst);
            drop(std::thread::spawn(move || {
                let end = serve(app.clone());
                CLOSE_PENDING.store(false, Ordering::SeqCst);
                OPEN.store(0, Ordering::SeqCst);
                // whoever closes it in the middle of the first steps is through with them, too
                app.guided(None);
                app.greet();
                if let Err(e) = end {
                    complain(&format!("{e:#}"));
                }
            }));
        }
        Err(-1) => {
            CLOSE_PENDING.store(false, Ordering::SeqCst);
        }
        Err(h) => unsafe {
            let h = HWND(h as *mut _);
            let _ = ShowWindow(h, SW_RESTORE);
            let _ = SetForegroundWindow(h);
            let _ = PostMessageW(Some(h), GO, WPARAM(0), LPARAM(0));
        },
    }
}

pub fn close() {
    let h = OPEN.load(Ordering::SeqCst);
    if h > 0 {
        let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    } else if h == -1 {
        CLOSE_PENDING.store(true, Ordering::SeqCst);
        // Re-check in case creation just published the HWND.
        let now = OPEN.load(Ordering::SeqCst);
        if now > 0 && CLOSE_PENDING.swap(false, Ordering::SeqCst) {
            let _ = unsafe { PostMessageW(Some(HWND(now as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }
}

pub fn complain(what: &str) {
    unsafe { MessageBoxW(None, &HSTRING::from(what), w!("SayHand"), MB_OK | MB_ICONERROR) };
}

/// Opens in the browser of the user. The page only names what it wants, it cannot name an address.
pub fn show(what: &str) {
    let url = match what {
        "privacy" => t(concat!("https://github.com/Lenfaa/sayhand", "/blob/main/README.zh-CN.md#%E9%9A%90%E7%A7%81"), concat!("https://github.com/Lenfaa/sayhand", "/blob/main/README.md#privacy")),
        "key-deepseek" => "https://platform.deepseek.com/api_keys",
        "key-api" => "https://platform.openai.com/api-keys",
        "pay-deepseek" => "https://platform.deepseek.com/top_up",
        "pay-api" => "https://platform.openai.com/settings/organization/billing/overview",
        "usage" => chatgpt::USAGE,
        "webview2" => "https://developer.microsoft.com/microsoft-edge/webview2/",
        _ => return,
    };
    unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL) };
}

/// The text on the clipboard, as far as it can be a key.
fn clipboard(h: HWND) -> Option<String> {
    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        OpenClipboard(Some(h)).ok()?;
        let read = || {
            let data = HGLOBAL(GetClipboardData(CF_UNICODETEXT).ok()?.0);
            let max_u16 = (GlobalSize(data) / size_of::<u16>()).min(4096);
            if max_u16 == 0 {
                return None;
            }
            let p = GlobalLock(data).cast::<u16>();
            if p.is_null() {
                return None;
            }
            let n = (0..max_u16).take_while(|i| *p.add(*i) != 0).count();
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, n));
            let _ = GlobalUnlock(data);
            Some(s.trim().to_string())
        };
        let s = read();
        let _ = CloseClipboard();
        s
    }
}

/// Puts a text on the clipboard.
fn copy(h: HWND, text: &str) -> windows::core::Result<()> {
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        OpenClipboard(Some(h))?;
        let put = || {
            EmptyClipboard()?;
            let data = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2)?;
            let p = GlobalLock(data).cast::<u16>();
            if p.is_null() {
                let _ = GlobalFree(Some(data));
                return Err(windows::core::Error::from_win32());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), p, wide.len());
            let _ = GlobalUnlock(data);
            // Windows owns `data` only after `SetClipboardData` succeeds.
            if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(data.0))) {
                let _ = GlobalFree(Some(data));
                return Err(e);
            }
            Ok(())
        };
        let done = put();
        let _ = CloseClipboard();
        done
    }
}

/// What the user gives to an AI that is to change the settings that are not in this window.
fn for_an_agent(folder: &std::path::Path) -> String {
    let (guide, settings) = (folder.join(t(prompts::GUIDES[0].0, prompts::GUIDES[1].0)), folder.join(prompts::SETTINGS));
    let (guide, settings) = (guide.display(), settings.display());
    t(
        format!("请帮我调整 SayHand 的设置。\n先读设置说明：{guide}\n再改设置文件：{settings}\n先问我想要什么效果，只改需要改的行，改完告诉我改了什么。保存后 SayHand 会自己重新读取。"),
        format!("Please help me adjust the settings of SayHand.\nRead the guide first: {guide}\nThen edit the settings file: {settings}\nAsk me what I want to achieve, change only the lines that need it, and tell me what you changed. SayHand reads the file again by itself once it is saved."),
    )
}

// ---- the key to hold ----

/// The user presses the key they want to hold from now on. No other program sees any of it.
#[derive(Clone, Copy, Default)]
struct Grab {
    window: isize,
    /// The modifiers that are down, those that were down together since the first of them, and the last one.
    held: u8,
    most: u8,
    last: u16,
}

impl Grab {
    /// Some: this is it, with the modifiers that go with it. Modifiers count when the first of them is let go.
    fn on(&mut self, vk: u16, down: bool) -> Option<(u16, u8)> {
        let m = keys::modifier(vk);
        if m == 0 {
            self.most = 0;
            return down.then_some((vk, self.held));
        }
        if down {
            (self.held, self.most, self.last) = (self.held | m, self.most | m, vk);
            return None;
        }
        self.held &= !m;
        Some((self.last, std::mem::take(&mut self.most))).filter(|x| x.1 != 0)
    }
}

thread_local! {
    static GRAB: Cell<Option<Grab>> = const { Cell::new(None) };
}

/// True: it was for us.
fn grabbed(vk: u16, down: bool) -> bool {
    let Some(mut g) = GRAB.get() else { return false };
    if let Some((vk, mods)) = g.on(vk, down) {
        let _ = unsafe { PostMessageW(Some(HWND(g.window as *mut _)), GRABBED, WPARAM(vk as usize), LPARAM(mods as isize)) };
    }
    GRAB.set(Some(g));
    true
}

unsafe extern "system" fn on_key(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 {
        let k = unsafe { &*(l.0 as *const KBDLLHOOKSTRUCT) };
        if grabbed(k.vkCode as u16, matches!(w.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN)) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

unsafe extern "system" fn on_mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code >= 0 && matches!(w.0 as u32, WM_XBUTTONDOWN | WM_XBUTTONUP) {
        let k = unsafe { &*(l.0 as *const MSLLHOOKSTRUCT) };
        let vk = if k.mouseData >> 16 == 1 { keys::MOUSE4 } else { keys::MOUSE5 };
        if grabbed(vk, w.0 as u32 == WM_XBUTTONDOWN) {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, w, l) }
}

/// The newest hook is asked first, so the one that waits for the present key hears nothing of it. Gone when this is dropped.
struct Hooks([HHOOK; 2]);

impl Hooks {
    fn new(window: HWND) -> Result<Self> {
        unsafe {
            let module = GetModuleHandleW(None)?;
            let keyboard = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), Some(module.into()), 0)?;
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), Some(module.into()), 0).inspect_err(|_| drop(UnhookWindowsHookEx(keyboard)))?;
            GRAB.set(Some(Grab { window: window.0 as isize, ..Default::default() }));
            Ok(Self([keyboard, mouse]))
        }
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        GRAB.set(None);
        self.0.iter().for_each(|h| drop(unsafe { UnhookWindowsHookEx(*h) }));
    }
}

// ---- the microphone ----

/// A microphone whose loudness the page shows. Nothing of it is kept or sent anywhere.
struct Ear(Arc<AtomicBool>);

impl Drop for Ear {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// How far the bars go for a sound that is so loud, 0 to 1: a quiet room shows nothing.
fn loud(peak: f32) -> f32 {
    ((level_meter::db(peak) as f32 + 55.0) / 45.0).clamp(0.0, 1.0)
}

/// Something for the window from another thread.
enum News {
    Say(Value),
    /// The microphones there are.
    Mics(Vec<String>),
}

struct Window {
    app: Arc<App>,
    hwnd: HWND,
    controller: ICoreWebView2Controller,
    web: ICoreWebView2,
    news: (Sender<News>, Receiver<News>),
    /// None: they are still being looked for. The page waits for them.
    mics: Option<Vec<String>>,
    /// The page is there.
    ready: bool,
    ear: Option<Ear>,
    hooks: Option<Hooks>,
    login: Option<tokio::task::AbortHandle>,
    /// Somebody else signed in than the last time. The next try may be anybody.
    anybody: Arc<std::sync::atomic::AtomicBool>,
}

thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

impl Window {
    fn say(&self, v: &Value) {
        let text = CoTaskMemPWSTR::from(v.to_string().as_str());
        let _ = unsafe { self.web.PostWebMessageAsJson(*text.as_ref().as_pcwstr()) };
    }

    fn state(&self) {
        if let Some(mics) = self.mics.as_ref().filter(|_| self.ready) {
            self.say(&json!({"say": "state", "state": state_of(&self.app, mics)}));
        }
    }

    /// For other threads to tell the window something.
    fn teller(&self) -> impl Fn(News) + Clone + Send + 'static {
        let (tx, h) = (self.news.0.clone(), self.hwnd.0 as isize);
        move |n| {
            if tx.send(n).is_ok() {
                let _ = unsafe { PostMessageW(Some(HWND(h as *mut _)), NEWS, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    /// Which microphones there are takes a moment to find out.
    fn look_for_mics(&self) {
        let tell = self.teller();
        std::thread::spawn(move || tell(News::Mics(names(audio::mics().into_iter().map(|m| m.1.name)))));
    }

    /// From now on the page is told how loud it is.
    fn hear(&mut self) {
        let (tell, over) = (self.teller(), Arc::new(AtomicBool::new(false)));
        self.ear = Some(Ear(over.clone()));
        let mic = self.app.accounts().microphone();
        // opening it takes a moment, and it lives as long as this thread
        std::thread::spawn(move || {
            let (tx, mut sound) = tokio::sync::mpsc::unbounded_channel();
            let level = move |e| {
                if let AudioEv::Level(l) = e {
                    tell(News::Say(json!({"say": "level", "v": loud(l)})));
                }
            };
            let _open = audio::start(&Source::Mic(mic), tx, level);
            while !over.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(40));
                while sound.try_recv().is_ok() {}
            }
        });
    }

    /// The user has pressed something while looking for a key to hold.
    fn pressed(&mut self, vk: u16, mods: u8) {
        if self.hooks.is_none() {
            return;
        }
        let name = keys::name_of(vk, mods);
        if name.is_some() || vk == keys::ESC {
            self.hooks = None;
        }
        self.say(&match name {
            Some(key) => json!({"say": "key", "name": keys::pretty(&key), "key": key}),
            None if vk == keys::ESC => json!({"say": "key", "stop": true}),
            None => json!({"say": "key"}),
        });
    }

    /// The first steps are done: the ball leaves the window for its place at the top of the screen.
    fn finish(&self) {
        let mut r = RECT::default();
        let mut corner = POINT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
            let _ = ClientToScreen(self.hwnd, &mut corner);
        }
        let k = r.right as f32 / SIZE.0;
        self.app.guided(Some(((corner.x as f32 + BALL.0.0 * k, corner.y as f32 + BALL.0.1 * k), BALL.1 * k)));
    }

    /// Do something that takes a while; what comes of it goes to the page.
    fn later(&self, f: impl Future<Output = Value> + Send + 'static) -> tokio::task::AbortHandle {
        let tell = self.teller();
        self.app.runtime.spawn(async move { tell(News::Say(f.await)) }).abort_handle()
    }

    /// Something was pressed.
    fn on(&mut self, m: &Value) {
        let s = |k: &str| m[k].as_str().unwrap_or("");
        let who = Who::named(s("who"));
        match s("do") {
            "ready" => {
                self.ready = true;
                self.state();
                let _ = self.fit(m["scale"].as_f64().unwrap_or(1.0));
                self.appear();
                let _ = unsafe { SetForegroundWindow(self.hwnd) };
                self.focus();
            }
            "set" => {
                match self.app.accounts().set(s("id"), s("value")) {
                    Ok(()) => {
                        self.app.speak();
                        self.app.changed(false);
                    }
                    Err(e) => complain(&format!("{e:#}")),
                }
                if s("id") == "mic" && self.ear.is_some() {
                    self.hear();
                }
                self.state();
            }
            "reset" => {
                match self.app.accounts().reset() {
                    Ok(()) => self.app.changed(false),
                    Err(e) => complain(&format!("{e:#}")),
                }
                self.state();
            }
            "connect" => {
                let (Some(who), app, key, to) = (who, self.app.clone(), s("key").to_string(), s("as").to_string()) else { return };
                let mics = self.mics.clone().unwrap_or_default();
                self.later(async move {
                    let (all, first) = (app.accounts(), !app.accounts().ready());
                    match all.connect(who, &key, &to).await {
                        Ok(()) => connected(&app, &mics, s_of(who), first),
                        Err(why) => json!({"say": "failed", "why": why}),
                    }
                });
            }
            "login" => {
                let (app, anybody, mics) = (self.app.clone(), self.anybody.clone(), self.mics.clone().unwrap_or_default());
                self.login = Some(self.later(async move {
                    let first = !app.accounts().ready();
                    let done = chatgpt::login(anybody.swap(false, Ordering::Relaxed)).await.and_then(|_| app.accounts().signed_in());
                    match done {
                        Ok(()) => connected(&app, &mics, "plan", first),
                        Err(e) => {
                            let other = format!("{e:#}").contains("另一个账号");
                            anybody.store(other, Ordering::Relaxed);
                            json!({"say": "failed", "why": if other { t("登录的是另一个账号", "That is a different account") } else { t("登录失败", "Sign-in failed") }})
                        }
                    }
                }));
            }
            "cancel" => {
                if let Some(l) = self.login.take() {
                    l.abort();
                }
            }
            "cut" => {
                let (Some(who), app, mics) = (who, self.app.clone(), self.mics.clone().unwrap_or_default()) else { return };
                self.later(async move {
                    let _ = app.accounts().cut(who).await;
                    app.changed(true);
                    json!({"say": "state", "state": state_of(&app, &mics)})
                });
            }
            "balance" => {
                let app = self.app.clone();
                self.later(async move { json!({"say": "balance", "text": app.accounts().balance().await.unwrap_or_default()}) });
            }
            "paste" => {
                if let Some(text) = clipboard(self.hwnd).filter(|t| !t.is_empty()) {
                    self.say(&json!({"say": "pasted", "text": text}));
                }
            }
            "open" => show(s("what")),
            "agent" => {
                if let Err(e) = copy(self.hwnd, &for_an_agent(&self.app.accounts().0.0)) {
                    complain(&e.message());
                }
            }
            // whoever is at work reads these again by itself
            "prefs" => {
                if let Err(e) = self.app.accounts().set_preferences(s("text")) {
                    complain(&format!("{e:#}"));
                }
                self.state();
            }
            "forget" => {
                if let Err(e) = self.app.accounts().clear_history() {
                    complain(&format!("{e:#}"));
                }
                self.state();
            }
            "hear" => {
                self.ear = None;
                if m["on"] == true {
                    self.hear();
                    self.look_for_mics();
                }
            }
            "grab" => {
                self.hooks = None;
                if m["on"] == true {
                    match Hooks::new(self.hwnd) {
                        Ok(h) => self.hooks = Some(h),
                        Err(_) => self.say(&json!({"say": "key", "stop": true})),
                    }
                }
            }
            "finish" => {
                self.finish();
                let _ = unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            }
            "close" => drop(unsafe { PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) }),
            _ => {}
        }
    }

    /// The page is made in a window that is not there yet, and so it stays hidden until it is told otherwise, even in a window that is there.
    fn appear(&self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), LATE);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = self.controller.SetIsVisible(true);
        }
    }

    fn focus(&self) {
        let _ = unsafe { self.controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC) };
    }

    /// As large as the page wants to be. If that is too large for the display, the page has to do with less.
    fn fit(&self, wants: f64) -> Result<()> {
        unsafe {
            let mut w = RECT::default();
            GetWindowRect(self.hwnd, &mut w)?;
            let (on, k) = display(POINT { x: (w.left + w.right) / 2, y: (w.top + w.bottom) / 2 });
            let (r, page) = place(on, k, wants as f32)?;
            if (page as f64) < wants {
                let (c, mut now) = (self.controller.cast::<ICoreWebView2Controller3>()?, 0.0);
                c.RasterizationScale(&mut now)?;
                c.SetShouldDetectMonitorScaleChanges(false)?;
                c.SetRasterizationScale(now * page as f64 / wants)?;
            }
            SetWindowPos(self.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE)?;
        }
        // our own message about the new size came while we were busy here
        self.fill();
        Ok(())
    }

    fn fill(&self) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
            let _ = self.controller.SetBounds(OldRect { left: 0, top: 0, right: r.right, bottom: r.bottom });
        }
    }
}

fn s_of(who: Who) -> &'static str {
    match who {
        Who::DeepSeek => "deepseek",
        Who::Plan => "plan",
        Who::Api => "api",
    }
}

/// Everything the page shows.
fn state_of(app: &App, mics: &[String]) -> Value {
    let mut s = app.accounts().state(mics);
    s["first"] = app.guiding().into();
    s["page"] = (*WANTED.lock().unwrap()).into();
    s
}

/// The same name twice is of no use: the settings know them by their names.
fn names(all: impl Iterator<Item = String>) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for n in all {
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

fn connected(app: &App, mics: &[String], who: &str, first: bool) -> Value {
    if first {
        app.first_account();
    }
    app.changed(false);
    json!({"say": "connected", "who": who, "state": state_of(app, mics)})
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // messages come in while the page is being told something, too
    let with = |f: &mut dyn FnMut(&mut Window)| {
        WINDOW.with(|x| {
            if let Ok(mut x) = x.try_borrow_mut()
                && let Some(x) = x.as_mut()
            {
                f(x);
            }
        })
    };
    match m {
        NEWS => with(&mut |x| {
            while let Ok(n) = x.news.1.try_recv() {
                match n {
                    News::Say(v) => x.say(&v),
                    News::Mics(m) if x.mics.as_ref() == Some(&m) => {}
                    News::Mics(m) => {
                        x.mics = Some(m);
                        x.state();
                    }
                }
            }
        }),
        GRABBED => with(&mut |x| x.pressed(w.0 as u16, l.0 as u8)),
        GO => with(&mut |x| {
            let page = *WANTED.lock().unwrap();
            if x.ready && !page.is_empty() {
                x.say(&json!({"say": "go", "page": page}));
            }
        }),
        // they do something else now
        WM_ACTIVATE if w.0 & 0xFFFF == 0 => with(&mut |x| {
            if x.hooks.take().is_some() {
                x.say(&json!({"say": "key", "stop": true}));
            }
        }),
        WM_TIMER if w.0 == LATE => unsafe {
            let _ = KillTimer(Some(h), LATE);
            let _ = ShowWindow(h, SW_SHOW);
            with(&mut |x| x.appear());
        },
        WM_SIZE => with(&mut |x| x.fill()),
        WM_SETFOCUS => with(&mut |x| x.focus()),
        WM_MOVE => with(&mut |x| drop(unsafe { x.controller.NotifyParentWindowPositionChanged() })),
        WM_DPICHANGED => unsafe {
            let r = &*(l.0 as *const RECT);
            let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
        },
        // the page goes first, then the window it is in
        WM_CLOSE => unsafe {
            let _ = ShowWindow(h, SW_HIDE);
            PostQuitMessage(0)
        },
        _ => return unsafe { DefWindowProcW(h, m, w, l) },
    }
    LRESULT(0)
}

const STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0);

/// Where the window goes, in the middle of this display, and how much larger than at 100 % its page can be. `k`: scaling of the display.
/// `page`: how much larger the page wants to be, for whoever has set larger text in Windows gets a larger page.
fn place(on: RECT, k: f32, page: f32) -> Result<(RECT, f32)> {
    let mut rim = RECT::default();
    unsafe { AdjustWindowRectExForDpi(&mut rim, STYLE, false, WINDOW_EX_STYLE(0), (96.0 * k) as u32)? };
    let (rw, rh) = (rim.right - rim.left, rim.bottom - rim.top);
    let page = page.min((on.right - on.left - rw) as f32 / SIZE.0).min((on.bottom - on.top - rh) as f32 / SIZE.1);
    let (w, h) = ((SIZE.0 * page).round() as i32 + rw, (SIZE.1 * page).round() as i32 + rh);
    let (left, top) = ((on.left + on.right - w) / 2, (on.top + on.bottom - h) / 2);
    Ok((RECT { left, top, right: left + w, bottom: top + h }, page))
}

/// The display with this point on it, without the taskbar, and its scaling.
fn display(p: POINT) -> (RECT, f32) {
    let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let _ = unsafe { GetMonitorInfoW(MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST), &mut i) };
    (i.rcWork, scaling((p.x, p.y)))
}

/// On the display with the mouse on it. Not shown yet.
fn frame() -> Result<HWND> {
    unsafe {
        let mut p = POINT::default();
        let _ = GetCursorPos(&mut p);
        let (on, k) = display(p);
        let module = GetModuleHandleW(None)?;
        let class = w!("sayhand settings");
        // Only allocate class brush/icon on first registration to avoid leaking GDI handles on re-open.
        let mut existing = WNDCLASSW::default();
        if GetClassInfoW(Some(module.into()), class, &mut existing).is_err() {
            let brush = CreateSolidBrush(COLORREF(PAGE));
            let icon = tray::icon(tray::COLORED, 0).unwrap_or_default();
            let atom = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: module.into(),
                lpszClassName: class,
                hbrBackground: brush,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hIcon: icon,
                ..Default::default()
            });
            if atom == 0 {
                let _ = windows::Win32::Graphics::Gdi::DeleteObject(brush.into());
                if !icon.0.is_null() {
                    let _ = DestroyIcon(icon);
                }
            }
        }
        let (r, _) = place(on, k, k)?;
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), class, w!("SayHand"), STYLE, r.left, r.top, r.right - r.left, r.bottom - r.top, None, None, Some(module.into()), None)?;
        // as white as the page. Windows 10 does not know these, and keeps its own colors
        for (what, color) in [(DWMWA_CAPTION_COLOR, PAGE), (DWMWA_TEXT_COLOR, TITLE), (DWMWA_BORDER_COLOR, 0xEAE7E6)] {
            let _ = DwmSetWindowAttribute(hwnd, what, (&raw const color).cast(), size_of::<u32>() as u32);
        }
        if let Some(i) = tray::icon(tray::COLORED, GetSystemMetrics(SM_CXSMICON)) {
            let prev = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(i.0 as isize)));
            if prev.0 != 0 {
                let _ = DestroyIcon(HICON(prev.0 as *mut _));
            }
        }
        Ok(hwnd)
    }
}

/// Ends when the user closes the window.
fn serve(app: Arc<App>) -> Result<()> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    let end = inside(app);
    unsafe { CoUninitialize() };
    end
}

fn inside(app: Arc<App>) -> Result<()> {
    if available().is_none() {
        let sure = unsafe { MessageBoxW(None, t(w!("需要 Microsoft Edge WebView2"), w!("Microsoft Edge WebView2 is required")), w!("SayHand"), MB_OKCANCEL) };
        if sure == IDOK {
            show("webview2");
        }
        return Ok(());
    }
    let hwnd = frame()?;
    unsafe { SetTimer(Some(hwnd), LATE, LATE_MS, None) };
    let made = page(hwnd);
    let (controller, web) = match made {
        Ok(x) => x,
        Err(e) => {
            unsafe {
                let old = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(0)));
                if old.0 != 0 {
                    let _ = DestroyIcon(HICON(old.0 as *mut _));
                }
                let _ = DestroyWindow(hwnd);
            }
            return Err(e.context(t("无法打开设置窗口", "The settings window can’t be opened")));
        }
    };
    WINDOW.set(Some(Window { app, hwnd, controller: controller.clone(), web: web.clone(), news: channel(), mics: None, ready: false, ear: None, hooks: None, login: None, anybody: Arc::default() }));
    WINDOW.with_borrow(|x| {
        let x = x.as_ref().expect("just set");
        x.look_for_mics();
        x.fill();
        // it took so long that the window is there already
        if unsafe { IsWindowVisible(hwnd) }.as_bool() {
            x.appear();
        }
    });
    OPEN.store(hwnd.0 as isize, Ordering::SeqCst);
    if CLOSE_PENDING.swap(false, Ordering::SeqCst) {
        let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
    let html = CoTaskMemPWSTR::from(with_pictures(HTML).as_str());
    unsafe {
        web.NavigateToString(*html.as_ref().as_pcwstr())?;
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        // the processes behind the page end with this
        let _ = controller.Close();
    }
    if let Some(l) = WINDOW.take().and_then(|w| w.login) {
        l.abort();
    }
    unsafe {
        let old = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(0)));
        if old.0 != 0 {
            let _ = DestroyIcon(HICON(old.0 as *mut _));
        }
        let _ = DestroyWindow(hwnd);
    }
    Ok(())
}

fn with_pictures(html: &str) -> String {
    let uri = |png: &[u8]| format!("data:image/png;base64,{}", base64::engine::general_purpose::STANDARD.encode(png));
    html.replace("{{ball}}", &uri(include_bytes!("../assets/ball.png"))).replace("{{pen}}", &uri(include_bytes!("../assets/pen.png"))).replace("{{light}}", &uri(include_bytes!("../assets/light.png")))
}

/// The version of WebView2 on this machine. Windows 11 has it from the beginning.
fn available() -> Option<String> {
    let mut v = OldPwstr::null();
    unsafe { GetAvailableCoreWebView2BrowserVersionString(OldPcwstr::null(), &mut v) }.ok()?;
    Some(take_pwstr(v)).filter(|v| !v.is_empty())
}

/// The empty page in this window.
fn page(hwnd: HWND) -> Result<(ICoreWebView2Controller, ICoreWebView2)> {
    let parent = OldHwnd(hwnd.0);
    let folder = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA?")?;
    let folder = CoTaskMemPWSTR::from(std::path::Path::new(&folder).join("SayHand").join("window").to_string_lossy().as_ref());
    let (tx, rx) = channel();
    CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
        Box::new(move |done| unsafe {
            CreateCoreWebView2EnvironmentWithOptions(OldPcwstr::null(), *folder.as_ref().as_pcwstr(), None, &done).map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |code, env| {
            code?;
            let _ = tx.send(env.ok_or_else(|| windows62::core::Error::from(E_POINTER)));
            Ok(())
        }),
    )
    .map_err(|e| anyhow!("{e}"))?;
    let env: ICoreWebView2Environment = rx.recv()??;
    let (tx, rx) = channel();
    CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
        Box::new(move |done| unsafe {
            // nothing of what is typed here is remembered by the browser
            let env = env.cast::<ICoreWebView2Environment10>().map_err(webview2_com::Error::WindowsError)?;
            let options = env.CreateCoreWebView2ControllerOptions().map_err(webview2_com::Error::WindowsError)?;
            options.SetIsInPrivateModeEnabled(true).map_err(webview2_com::Error::WindowsError)?;
            env.CreateCoreWebView2ControllerWithOptions(parent, &options, &done).map_err(webview2_com::Error::WindowsError)
        }),
        Box::new(move |code, c| {
            code?;
            let _ = tx.send(c.ok_or_else(|| windows62::core::Error::from(E_POINTER)));
            Ok(())
        }),
    )
    .map_err(|e| anyhow!("{e}"))?;
    let controller: ICoreWebView2Controller = rx.recv()??;
    unsafe {
        let web = controller.CoreWebView2()?;
        if let Ok(c) = controller.cast::<ICoreWebView2Controller2>() {
            c.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 255, R: 252, G: 252, B: 253 })?;
        }
        // nothing in it reminds of a browser
        let s = web.Settings()?;
        s.SetAreDefaultContextMenusEnabled(false)?;
        s.SetAreDevToolsEnabled(false)?;
        s.SetIsZoomControlEnabled(false)?;
        s.SetIsStatusBarEnabled(false)?;
        if let Ok(s) = s.cast::<ICoreWebView2Settings3>() {
            s.SetAreBrowserAcceleratorKeysEnabled(false)?;
        }
        if let Ok(s) = s.cast::<ICoreWebView2Settings4>() {
            s.SetIsPasswordAutosaveEnabled(false)?;
            s.SetIsGeneralAutofillEnabled(false)?;
        }
        let mut token = 0;
        web.add_WebMessageReceived(
            &WebMessageReceivedEventHandler::create(Box::new(|_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut text = OldPwstr::null();
                args.WebMessageAsJson(&mut text)?;
                if let Ok(v) = serde_json::from_str::<Value>(&take_pwstr(text)) {
                    WINDOW.with(|x| {
                        if let Ok(mut x) = x.try_borrow_mut()
                            && let Some(x) = x.as_mut()
                        {
                            x.on(&v);
                        }
                    });
                }
                Ok(())
            })),
            &mut token,
        )?;
        // our own page is the only one that is ever shown
        let mut first = true;
        web.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if !std::mem::take(&mut first) && let Some(args) = args {
                    args.SetCancel(true)?;
                }
                Ok(())
            })),
            &mut token,
        )?;
        web.add_NewWindowRequested(
            &NewWindowRequestedEventHandler::create(Box::new(|_, args| match args {
                Some(args) => args.SetHandled(true),
                None => Ok(()),
            })),
            &mut token,
        )?;
        Ok((controller, web))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_needs_nothing_from_outside() {
        let page = with_pictures(HTML);
        assert!(!page.contains("{{") && page.contains("default-src 'none'"));
        for outside in ["http://", "https://", "src=\"", "@import"] {
            assert!(!page.contains(outside), "{outside}");
        }
        // what fits into one call
        assert!(page.len() < 2_000_000);
    }

    #[test]
    fn the_window_is_as_large_as_its_page_and_stays_on_the_display() {
        let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
        let on = RECT { left: 100, top: 0, right: 2660, bottom: 1392 };
        let (usual, _) = place(on, 1.0, 1.0).unwrap();
        let (large, page) = place(on, 1.0, 1.1).unwrap();
        assert_eq!((size(large).0 - size(usual).0, size(large).1 - size(usual).1, page), (44, 67, 1.1), "only the page grows, not the rim");
        assert!((usual.left + usual.right - 2760).abs() <= 1);
        // a small display, and text more than twice as large
        let on = RECT { left: 0, top: 0, right: 1366, bottom: 728 };
        let (r, page) = place(on, 1.0, 2.25).unwrap();
        assert!(r.top >= 0 && r.bottom <= 728 && page > 0.95 && page < 1.1, "{r:?} {page}");
    }

    #[test]
    fn modifiers_count_when_they_are_let_go() {
        let press = |all: &[(u16, bool)]| {
            let mut g = Grab::default();
            all.iter().filter_map(|(k, down)| g.on(*k, *down)).map(|(k, m)| keys::name_of(k, m)).collect::<Vec<_>>()
        };
        let (ctrl, alt, right) = (0xA2, 0xA4, keys::RIGHT_CTRL);
        let name = |s: &str| vec![Some(s.to_string())];
        assert_eq!(press(&[(0x77, true), (0x77, false)]), name("f8"));
        assert_eq!(press(&[(ctrl, true), (ctrl, true), (alt, true), (ctrl, false), (alt, false)]), name("ctrl+alt"));
        assert_eq!(press(&[(right, true), (right, false)]), name("right_ctrl"));
        assert_eq!(press(&[(ctrl, true), (ctrl, false)]), [None], "one alone begins too many shortcuts");
        assert_eq!(press(&[(ctrl, true), (b'C' as u16, true), (b'C' as u16, false), (ctrl, false)]), [None], "and this is one");
    }

    #[test]
    fn the_same_microphone_is_there_once() {
        assert_eq!(names(["a", "b", "a"].map(String::from).into_iter()), ["a", "b"]);
        assert!(loud(0.0) == 0.0 && loud(0.0005) == 0.0 && loud(0.05) > 0.5 && loud(1.0) == 1.0);
    }

    /// The ball that leaves the window begins where the page has drawn it.
    #[test]
    fn the_page_and_the_window_agree_where_the_ball_is() {
        assert!(HTML.contains(&format!("ready: [{}, {}]", BALL.1, BALL.0.1)) && BALL.0.0 * 2.0 == SIZE.0);
    }

    #[test]
    fn everything_the_page_asks_for_is_understood() {
        let source = include_str!("settings_window.rs");
        for part in HTML.split("tell(\"").skip(1) {
            let name = part.split('"').next().unwrap();
            assert!(source.contains(&format!("\"{name}\" =>")), "{name}");
        }
    }
}
