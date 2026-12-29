//! The program with its interface: the icon beside the clock, the ball at the top of the screen and the settings window live as long as the
//! program does. What does the work comes and goes behind them: it starts anew whenever something was changed that it has to know from the
//! beginning, so the user never has to restart anything.
use crate::accounts::{self, Accounts};
use crate::agent::Ev;
use crate::ball::{Ball, Engine, Wish};
use crate::config::Config;
use crate::console_input::Typed;
use crate::input_hook::GuardEv;
use crate::overlay::{Press, StopButton};
use crate::prompts::{Home, read_text};
use crate::trouble::{Cure, Trouble};
use crate::ui::{Face, Front, t};
use crate::{Args, settings_window, tray, ui};
use anyhow::{Context, Result};
use futures_util::FutureExt;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::w;

/// So long the work gets to let go of everything.
const LETS_GO: Duration = Duration::from_secs(10);
/// So often the settings file is looked at: the user, or their AI, may have changed it.
const REREAD: Duration = Duration::from_millis(800);

enum Order {
    /// Something was changed. `now`: it cannot wait until the task is done.
    Changed { now: bool },
    Wish(Wish),
    Quit,
}

/// How the user is heard.
#[derive(Clone, Debug, PartialEq)]
pub enum Heard {
    Always,
    /// While this key is held.
    Key(String),
    Typing,
}

pub struct App {
    pub ball: Ball,
    /// Shared by the ball, which knows where its buttons are, and the mouse hook.
    pub buttons: StopButton,
    folder: std::path::PathBuf,
    orders: UnboundedSender<Order>,
    /// Into the work, while there is one.
    work: Mutex<Option<UnboundedSender<Ev>>>,
    face: Mutex<Face>,
    /// The first account was connected just now, so the user is told how to begin, once the settings window is gone.
    fresh: AtomicBool,
    /// The settings file as it was when the work began.
    read: Mutex<String>,
    /// The window leads the user through the first steps. Nothing works until they are done with it.
    guiding: AtomicBool,
    /// The user does not want to see the ball while nothing goes on.
    hidden: AtomicBool,
    heard: Mutex<Heard>,
    tray: AtomicIsize,
    pub runtime: tokio::runtime::Handle,
}

impl App {
    pub fn accounts(&self) -> Accounts {
        Accounts(Home(self.folder.clone()))
    }

    /// Nothing listens and nothing works.
    pub fn paused(&self) -> bool {
        !self.running() || !self.face.lock().unwrap().open
    }

    pub fn running(&self) -> bool {
        self.work.lock().unwrap().is_some()
    }

    pub fn hidden(&self) -> bool {
        self.hidden.load(Ordering::Relaxed)
    }

    /// Only the ball: everything else goes on as before.
    pub fn hide(&self, yes: bool) {
        self.hidden.store(yes, Ordering::Relaxed);
        self.ball.hide(yes);
    }

    /// The user sends the ball away. Nobody is listened to by something they cannot see, so that comes to an end first.
    pub fn dismiss(&self) {
        if self.busy() {
            return;
        }
        let (always, held) = {
            let f = self.face.lock().unwrap();
            (f.live && f.open, f.mic)
        };
        // first this, and it goes without a word
        self.hide(true);
        if always {
            self.pause(true);
        } else if held {
            self.send(Ev::Guard(GuardEv::Halt));
        }
    }

    /// The language that is set, for everything the user reads from now on.
    pub fn speak(&self) {
        ui::speak(self.accounts().lang());
    }

    /// A task is going on. Then the ball is there, whatever the user has chosen.
    pub fn busy(&self) -> bool {
        let f = self.face.lock().unwrap();
        f.question.is_some() || f.bar.as_ref().is_some_and(|b| b.stop)
    }

    pub fn tray_is(&self, window: isize) {
        self.tray.store(window, Ordering::Relaxed);
    }

    fn refresh_tray(&self) {
        match self.tray.load(Ordering::Relaxed) {
            0 => {}
            h => tray::refresh(h),
        }
    }

    /// What the agent says about itself.
    fn told(&self, f: Front) {
        if let Front::Face(new) = &f {
            let old = std::mem::replace(&mut *self.face.lock().unwrap(), new.clone());
            if old.open != new.open {
                self.refresh_tray();
            }
        }
        self.ball.told(f);
    }

    fn send(&self, ev: Ev) {
        if let Some(tx) = &*self.work.lock().unwrap() {
            let _ = tx.send(ev);
        }
    }

    /// What the mouse and keyboard hook has found out.
    pub fn guard(&self, g: GuardEv) {
        let listens = {
            let f = self.face.lock().unwrap();
            f.live && f.open
        };
        let halt = g == GuardEv::Halt;
        if halt {
            // to be seen before anything has come of it
            self.ball.pressed(Press::Stop);
        }
        if let GuardEv::Front(p) = g {
            self.ball.pressed(p);
        }
        self.send(Ev::Guard(g));
        // whoever stops it while it listens all the time does not want to be heard either
        if halt && listens {
            self.send(Ev::Guard(GuardEv::Session(false)));
        }
    }

    pub fn pause(&self, yes: bool) {
        self.send(Ev::Guard(GuardEv::Session(!yes)));
    }

    /// The work has begun.
    pub fn up(&self, tx: UnboundedSender<Ev>, heard: Heard) {
        *self.heard.lock().unwrap() = heard;
        *self.work.lock().unwrap() = Some(tx);
        self.greet();
        self.refresh_tray();
    }

    /// Say how to begin, if that is new to the user and they are looking.
    pub fn greet(&self) {
        if settings_window::is_open() || !self.running() || !self.fresh.swap(false, Ordering::Relaxed) {
            return;
        }
        match &*self.heard.lock().unwrap() {
            Heard::Always => {}
            Heard::Key(k) => self.ball.hint(&t(format!("按住 {k} 说话"), format!("Hold {k} and talk"))),
            Heard::Typing => self.ball.hint(t("点按输入", "Click to type")),
        }
    }

    fn down(&self) {
        *self.work.lock().unwrap() = None;
        *self.face.lock().unwrap() = Face::default();
        self.buttons.set_all(vec![]);
        self.refresh_tray();
    }

    /// `page`: which one of the window; "": the first.
    pub fn settings(self: &Arc<Self>, page: &'static str) {
        settings_window::open(self.clone(), page);
    }

    pub fn guiding(&self) -> bool {
        self.guiding.load(Ordering::Relaxed)
    }

    /// The first steps are done, or the user has closed the window: from now on the program works with what there is. `from`: the ball comes
    /// out of the window, see `Ball::from`.
    pub fn guided(&self, from: Option<((f32, f32), f32)>) {
        if !self.guiding.swap(false, Ordering::Relaxed) {
            return;
        }
        if let Some((mid, side)) = from {
            // they have just read how to talk
            self.fresh.store(false, Ordering::Relaxed);
            self.ball.from(mid, side);
        }
        self.changed(true);
    }

    /// The settings are different from now on.
    pub fn changed(&self, now: bool) {
        let _ = self.orders.send(Order::Changed { now });
    }

    pub fn first_account(&self) {
        self.fresh.store(true, Ordering::Relaxed);
    }

    pub fn quit(&self) {
        let _ = self.orders.send(Order::Quit);
    }

    fn wish(self: &Arc<Self>, w: Wish) {
        match w {
            Wish::Line(l) => self.send(Ev::Typed(Typed::Line(l))),
            Wish::Press(Press::Menu) => self.menu(),
            Wish::Mend(x) => match x.cure() {
                Some(Cure::Settings(page)) => self.settings(page),
                Some(Cure::Web(what)) => settings_window::show(what),
                _ => self.send(Ev::Guard(GuardEv::Again)),
            },
            Wish::Press(Press::Mend) => self.pause(false),
            Wish::Press(Press::Hide) => self.dismiss(),
            Wish::Press(_) => {}
        }
    }
}

impl App {
    /// The menu of the ball. It needs a window that can take the focus, and that is the one of the icon.
    fn menu(&self) {
        match self.tray.load(Ordering::Relaxed) {
            0 => {}
            h => tray::menu_of_the_ball(h),
        }
    }
}

enum End {
    Quit,
    Again,
    Failed(String),
}

/// One stretch of work, until it fails, something was changed, or the user leaves.
async fn work(app: &Arc<App>, orders: &mut UnboundedReceiver<Order>) -> End {
    let made = || -> Result<_> {
        let home = Home(app.folder.clone());
        *app.read.lock().unwrap() = read_text(&home.settings())?;
        let mut cfg = Config::load(&home.settings(), None, None)?.beside(&home.0);
        accounts::fit(&mut cfg);
        ui::speak(cfg.lang());
        home.prepare_for(&cfg.provider.name, cfg.provider.api)?;
        let prompts = home.prompts(&cfg.provider.name, cfg.provider.api)?;
        Ok((cfg, prompts))
    };
    let (cfg, prompts) = match made() {
        Ok(x) => x,
        Err(e) => return End::Failed(format!("{e:#}")),
    };
    let args = Args { rest: vec!["--execute".into(), "--start".into()] };
    let run = AssertUnwindSafe(crate::run(cfg, prompts, args, Some(app.clone()))).catch_unwind();
    tokio::pin!(run);
    let (mut again, mut at_once, mut tick) = (false, false, tokio::time::interval(Duration::from_millis(300)));
    let end = loop {
        tokio::select! {
            r = &mut run => return match r {
                _ if again => End::Again,
                Ok(Ok(())) => End::Failed(t("已停止", "Stopped").into()),
                Ok(Err(e)) => End::Failed(format!("{e:#}")),
                Err(_) => End::Failed(t("程序内部错误", "Internal error").into()),
            },
            o = orders.recv() => match o {
                None | Some(Order::Quit) => break End::Quit,
                Some(Order::Changed { now }) => {
                    (again, at_once) = (true, at_once | now);
                    tick.reset();
                }
                Some(Order::Wish(w)) => app.wish(w),
            },
            _ = tick.tick(), if again && (at_once || !app.busy()) => break End::Again,
        }
    };
    // before it is up there is nothing yet that has to be let go
    if app.running() {
        app.send(Ev::Leave);
        let _ = tokio::time::timeout(LETS_GO, &mut run).await;
    }
    end
}

/// Whether the file has been changed by somebody else, and they are done with it: it is the same twice in a row.
fn rewritten(known: &mut String, last: &mut String, now: String) -> bool {
    let done = now == *last && now != *known;
    if done {
        known.clone_from(&now);
    }
    *last = now;
    done
}

/// Whatever is written into the settings file counts without a restart.
async fn reread(app: Arc<App>) {
    let (file, mut last, mut tick) = (Home(app.folder.clone()).settings(), String::new(), tokio::time::interval(REREAD));
    let mut stamp: Option<(u64, Option<std::time::SystemTime>)> = None;
    loop {
        tick.tick().await;
        let cur = std::fs::metadata(&file).ok().map(|m| (m.len(), m.modified().ok()));
        if cur.is_some() && cur == stamp {
            continue;
        }
        // whoever writes it may have it to themselves for a moment
        let Ok(now) = read_text(&file) else { continue };
        stamp = cur;
        if rewritten(&mut app.read.lock().unwrap(), &mut last, now) {
            app.changed(false);
        }
    }
}

async fn engine(app: Arc<App>, mut orders: UnboundedReceiver<Order>) {
    if !app.accounts().ready() {
        // nothing is connected yet
        app.guiding.store(true, Ordering::Relaxed);
    }
    if app.guiding() {
        app.settings("");
    }
    loop {
        let mut trouble = None;
        if app.guiding() {
            app.ball.engine(Engine::Off);
        } else if app.accounts().ready() {
            app.ball.engine(Engine::Starting);
            let end = work(&app, &mut orders).await;
            app.down();
            match end {
                End::Quit => return,
                End::Again => continue,
                End::Failed(why) => {
                    let known = Trouble::of(&why, app.accounts().api());
                    trouble = Some(known.and_then(Trouble::cure).unwrap_or(Cure::Again));
                    app.ball.engine(match known {
                        Some(k) => Engine::Trouble { text: k.text(), button: k.button().into(), why: String::new() },
                        None => Engine::Trouble { text: t("未能启动", "Couldn’t start").into(), button: t("重试", "Try again").into(), why },
                    });
                }
            }
        } else {
            trouble = Some(Cure::Settings(""));
            app.ball.engine(Engine::Trouble { text: t("未连接账号", "No account").into(), button: t("连接", "Connect").into(), why: String::new() });
        }
        loop {
            match orders.recv().await {
                None | Some(Order::Quit) => return,
                Some(Order::Changed { .. }) => break,
                Some(Order::Wish(Wish::Press(Press::Mend))) => match trouble {
                    Some(Cure::Again) => break,
                    Some(Cure::Settings(page)) => app.settings(page),
                    Some(Cure::Web(what)) => settings_window::show(what),
                    None => {}
                },
                Some(Order::Wish(Wish::Press(Press::Menu))) => app.menu(),
                Some(Order::Wish(_)) => {}
            }
        }
    }
}

/// The whole program, until the user leaves it. `guide`: with the first steps, even if they have been done before.
pub fn start(guide: bool) -> Result<()> {
    // the handle is never closed, so the name is taken as long as we are there
    let only = unsafe { CreateMutexW(None, false, w!("Local\\SayHand")) }.context("CreateMutexW");
    if only.is_ok() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if let Some(h) = tray::other() {
            tray::wake(h);
        }
        return Ok(());
    }
    let home = Home::of_the_program()?;
    home.prepare()?;
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let (orders, orders_rx) = unbounded_channel();
    let (buttons, wishes) = (StopButton::default(), orders.clone());
    let ball = Ball::start(buttons.clone(), move |w| drop(wishes.send(Order::Wish(w))))?;
    let app = Arc::new(App {
        ball,
        buttons,
        folder: home.0,
        orders,
        work: Mutex::default(),
        face: Mutex::default(),
        fresh: AtomicBool::new(false),
        read: Mutex::default(),
        guiding: AtomicBool::new(guide),
        hidden: AtomicBool::new(false),
        heard: Mutex::new(Heard::Typing),
        tray: AtomicIsize::new(0),
        runtime: runtime.handle().clone(),
    });
    app.speak();
    *app.read.lock().unwrap() = read_text(&app.accounts().0.settings()).unwrap_or_default();
    runtime.spawn(reread(app.clone()));
    let ears = Arc::downgrade(&app);
    ui::set_front(move |f| {
        if let Some(app) = ears.upgrade() {
            app.told(f);
        }
    });
    let (working, handle) = (app.clone(), runtime.handle().clone());
    let engine = std::thread::spawn(move || {
        handle.block_on(engine(working.clone(), orders_rx));
        // also when it was Windows that wanted us to go
        match working.tray.load(Ordering::Relaxed) {
            0 => {}
            h => tray::leave(h),
        }
    });
    let end = tray::serve(app.clone());
    settings_window::close();
    app.quit();
    let _ = engine.join();
    app.ball.quit();
    runtime.shutdown_timeout(Duration::from_secs(1));
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_file_counts_once_somebody_is_done_with_it() {
        let (mut known, mut last) = ("a".to_string(), String::new());
        let mut see = |now: &str| rewritten(&mut known, &mut last, now.into());
        assert_eq!(["a", "a", "ab", "abc", "abc", "abc", "a", "a"].map(&mut see), [false, false, false, false, true, false, false, true]);
    }
}
