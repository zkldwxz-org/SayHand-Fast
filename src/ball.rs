//! What the user sees of us while the interface is there: a ball in the middle of the upper edge with our pointer set into it, and beside it
//! what is going on. When there is something to do the pointer flies out, leaves a gap, and comes back into it when that is over.
//! Both windows let clicks through and are left out of captures. The mouse hook finds out whether the user means one of the buttons;
//! only while no work can go on, and there is no hook, the ball takes the clicks itself.
//! All sizes are in units: pixels at 100 % scaling.
use crate::annotate::{Draw, Measure, Rgb};
use crate::annotate_window::{D2, Dib};
use crate::overlay::{Bar, Pointer, Press, StopButton, display, scaling};
use crate::trouble::Trouble;
use crate::type_box::{self, Room, Said, Sizes, TypeBox};
use crate::ui::{Face, Front, t};
use anyhow::{Context, Result};
use std::cell::Cell;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

/// Height of the white strip, and how far below the edge it is.
const HIGH: f32 = 44.0;
const TOP: f32 = 12.0;
/// The button that opens the microphone, in the lower right corner while the user types.
const MIC: f32 = 30.0;
/// The little cross that sends the ball away: how large it is, and where from the upper right corner of the strip, or of the ball alone.
const CROSS: f32 = 20.0;
const CROSS_AT: (f32, f32) = (-3.0, 1.0);
const CROSS_ALONE: f32 = 3.0;
/// The picture of the ball: side, and where it is in the strip. `MID`: the middle of the ball in it, `TIP`: the tip of the pointer.
const FRAME: f32 = 54.0;
const LEFT: f32 = -4.0;
const MID: f32 = 0.45;
const TIP: f32 = 0.36;
/// The picture of the pointer on its way, with the usual size of the pointer in the settings.
const FLYING: f32 = 48.0;
const USUAL: f32 = 20.0;
/// Every picture has so much free space around it.
const ROOM: f32 = 8.0;
/// Where the words begin, and how wide they and those below them may get.
const WORDS: f32 = 57.0;
const WIDE: f32 = 250.0;
const NOTE_WIDE: f32 = 300.0;
/// The strip while the user types, short and long; what is beside the text at the right; and how many lines there are before it scrolls.
const SHORT: f32 = 214.0;
const LONG: f32 = 392.0;
const SIDE: f32 = 45.0;
const ROWS: u32 = 5;
const FONT: f32 = 14.0;
/// Free space for the shadow.
const SHADOW: f32 = 44.0;
/// More of a text than this is not shown.
const NOTE_HIGH: f32 = 220.0;

const INK: Rgb = Rgb(34, 37, 45);
const SOFT: Rgb = Rgb(241, 242, 244);
const DARK: Rgb = Rgb(44, 48, 58);
const WHITE: Rgb = Rgb(255, 255, 255);
const SUB: Rgb = Rgb(100, 103, 113);
const SHADE: Rgb = Rgb(24, 28, 38);
const SLATE: Rgb = Rgb(74, 79, 91);

/// How long a few words stay, the mark that something is done, and how to begin.
const NOTE_STAYS: Duration = Duration::from_secs(5);
const DONE_STAYS: Duration = Duration::from_millis(1100);
const TROUBLE_STAYS: Duration = Duration::from_secs(12);
const HINT_STAYS: Duration = Duration::from_millis(3600);
/// The button shows that it was pressed, then it says that it is over.
const PRESSED_FOR: Duration = Duration::from_millis(190);
const STOPPED_STAYS: Duration = Duration::from_millis(1600);
/// So long the pointer takes on its way home, and catches up on its way out: the work does not wait for it.
const HOME: f32 = 0.9;
const CATCH_UP: f32 = 0.24;
const TAP: f32 = 0.5;
/// So long the strip wobbles when it gets longer or higher under what is typed.
const WOBBLE: f32 = 0.5;
/// The light around the pointer: how far it goes from its middle, and its color.
const GLOW: f32 = 48.0;
const SHINE: Rgb = Rgb(118, 146, 255);
/// How long the ball flies out of the window to its place.
const ARRIVES: f32 = 0.9;

/// Whether there is anything behind the ball.
#[derive(Clone, Debug, PartialEq)]
pub enum Engine {
    /// Nothing to work with yet: there is no ball.
    Off,
    Starting,
    On,
    /// It could not start: what to say, what the button beside it says, and why.
    Trouble { text: String, button: String, why: String },
}

/// What the user wants.
#[derive(Clone, Debug, PartialEq)]
pub enum Wish {
    Press(Press),
    /// The button beside this was pressed.
    Mend(Trouble),
    /// This was typed.
    Line(String),
}

// ---- what is shown ----

/// What stands at the right end.
#[derive(Clone, Debug, PartialEq)]
enum Right {
    Nothing,
    Stop,
    Check,
    Answer,
    Mend(String),
}

/// What the ball does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pose {
    Rest,
    Hear,
    Think,
    /// Grey.
    Off,
}

#[derive(Clone, Debug, PartialEq)]
struct Look {
    text: String,
    note: String,
    right: Right,
    pose: Pose,
    /// There is a button that opens the microphone.
    mic: bool,
    typing: Option<Room>,
}

impl Look {
    fn ball(pose: Pose) -> Self {
        Self { text: String::new(), note: String::new(), right: Right::Nothing, pose, mic: false, typing: None }
    }

    fn words(text: &str, right: Right, pose: Pose) -> Self {
        Self { text: text.into(), right, ..Self::ball(pose) }
    }

    /// The ball stands alone, without anything white behind it.
    fn bare(&self) -> bool {
        self.text.is_empty() && self.note.is_empty() && self.typing.is_none()
    }
}

/// Everything the ball knows.
struct State {
    face: Face,
    engine: Engine,
    note: Option<(String, Instant)>,
    done: Option<Instant>,
    hint: Option<(String, Instant)>,
    trouble: Option<(Trouble, Instant)>,
    typing: Option<Room>,
    /// What the last task was called.
    last: String,
    /// When the user stopped it, and what was to be seen then.
    stopped: Option<(Instant, Look)>,
    /// The user does not want to see it as long as nothing goes on.
    hidden: bool,
}

impl State {
    /// None: there is no ball.
    fn look(&self, now: Instant) -> Option<Look> {
        let fresh = |t: Instant, stays| now.saturating_duration_since(t) < stays;
        let f = &self.face;
        let mut look = match (&self.engine, &self.stopped) {
            (Engine::Off, _) => return None,
            (Engine::Trouble { text, button, why }, _) => return Some(Look { note: why.clone(), ..Look::words(text, Right::Mend(button.clone()), Pose::Off) }),
            _ if self.typing.is_some() => return Some(Look { typing: self.typing, mic: !f.typed_only && !f.mic, ..Look::ball(Pose::Rest) }),
            (_, Some((at, was))) if fresh(*at, PRESSED_FOR) => return Some(was.clone()),
            (_, Some((at, _))) if fresh(*at, STOPPED_STAYS) => return Some(Look::words(t("已停止", "Stopped"), Right::Nothing, Pose::Off)),
            (Engine::Starting, _) => Look::ball(Pose::Think),
            (Engine::On, _) => self.at_work(now),
        };
        if let Some((text, _)) = self.note.as_ref().filter(|n| look.note.is_empty() && fresh(n.1, NOTE_STAYS)) {
            look.note = text.clone();
        }
        // whoever is listened to can see it, always
        (!self.hidden || !look.bare() || f.mic).then_some(look)
    }

    fn at_work(&self, now: Instant) -> Look {
        let f = &self.face;
        if let Some(q) = &f.question {
            return Look::words(q, Right::Answer, Pose::Rest);
        }
        if let Some((x, _)) = self.trouble.filter(|x| now.saturating_duration_since(x.1) < TROUBLE_STAYS) {
            return Look::words(&x.text(), if x.cure().is_some() { Right::Mend(x.button().into()) } else { Right::Nothing }, Pose::Off);
        }
        if f.lost {
            return Look::words(t("语音未连接", "Voice is offline"), Right::Mend(t("连接", "Connect").into()), Pose::Off);
        }
        if let Some(b) = f.bar.as_ref().filter(|b| b.stop || !f.live) {
            let pose = if f.hears { Pose::Hear } else if f.paused { Pose::Off } else if b.moves { Pose::Think } else { Pose::Rest };
            let look = Look::words(short(&b.text), if b.stop || f.mic { Right::Stop } else { Right::Nothing }, pose);
            return Look { note: if f.paused && f.named { t("刚才被你打断了，先别动键盘鼠标。", "You interrupted this. Leave the mouse and keyboard for a moment.").into() } else { String::new() }, ..look };
        }
        if self.done.is_some_and(|d| now.saturating_duration_since(d) < DONE_STAYS) {
            return Look::words(if self.last.is_empty() { t("已完成", "Done") } else { &self.last }, Right::Check, Pose::Rest);
        }
        if let Some((text, _)) = self.hint.as_ref().filter(|h| now.saturating_duration_since(h.1) < HINT_STAYS) {
            return Look::words(text, Right::Nothing, Pose::Rest);
        }
        match (f.live, f.open, f.up) {
            (true, true, true) => Look::words(t("聆听中", "Listening"), Right::Stop, if f.hears { Pose::Hear } else { Pose::Rest }),
            (true, true, false) => Look::ball(Pose::Think),
            (_, false, _) => Look::ball(Pose::Off),
            _ if f.mic => Look::words(t("聆听中", "Listening"), Right::Stop, Pose::Hear),
            _ => Look::ball(if f.hears { Pose::Hear } else { Pose::Rest }),
        }
    }

    /// When the look changes without anybody saying anything.
    fn next(&self, now: Instant) -> Option<Duration> {
        let left = |since: Option<Instant>, stays: Duration| since.and_then(|s| (s + stays).checked_duration_since(now));
        let stopped = self.stopped.as_ref().map(|s| s.0);
        [left(stopped, PRESSED_FOR), left(stopped, STOPPED_STAYS), left(self.note.as_ref().map(|n| n.1), NOTE_STAYS), left(self.done, DONE_STAYS), left(self.trouble.map(|x| x.1), TROUBLE_STAYS), left(self.hint.as_ref().map(|h| h.1), HINT_STAYS)].into_iter().flatten().min()
    }

    fn told(&mut self, f: Front) {
        match f {
            Front::Face(face) => {
                if let Some(b) = face.bar.as_ref().filter(|b| b.stop && face.named) {
                    self.last = b.text.clone();
                } else if face.bar.as_ref().is_some_and(|b| b.stop) && self.face.bar.is_none() {
                    self.last.clear();
                }
                let (old, now) = (&self.face, Instant::now());
                if face.mic && !old.mic || face.bar.is_some() && old.bar.is_none() || face.question.is_some() {
                    // it goes on already
                    self.stopped = None;
                } else if self.stopped.is_none() && !self.hidden && self.trouble.is_none() && old.live && old.open && !face.open && !face.lost {
                    // switched off in some other way than with the button
                    self.stopped = Some((now.checked_sub(PRESSED_FOR).unwrap_or(now), Look::ball(Pose::Off)));
                }
                if face.hears && !old.hears || face.bar.is_some() && old.bar.is_none() {
                    // they try it again
                    self.trouble = None;
                }
                self.face = face;
            }
            Front::Trouble(x) => self.trouble = x.map(|x| (x, Instant::now())),
            Front::Done => self.done = Some(Instant::now()),
            Front::Note(text) => self.note = Some((text, Instant::now())),
        }
    }

    /// The user has pressed the button. That is to be seen at once, whatever the work still has to finish.
    fn stop(&mut self, now: Instant) {
        if self.stopped.as_ref().is_none_or(|s| now.saturating_duration_since(s.0) > STOPPED_STAYS)
            && let Some(was) = self.look(now)
        {
            self.stopped = Some((now, Look { pose: Pose::Off, ..was }));
        }
    }

    /// Nothing is being done that the user has to see, so the ball may go.
    fn idle(&self) -> bool {
        let f = &self.face;
        self.engine == Engine::On && f.question.is_none() && !f.bar.as_ref().is_some_and(|b| b.stop)
    }

    /// How far the button is with going in and coming out, 0 to 1.
    fn pushed(&self, now: Instant) -> Option<f32> {
        let (at, _) = self.stopped.as_ref()?;
        Some(now.saturating_duration_since(*at).as_secs_f32() / PRESSED_FOR.as_secs_f32()).filter(|p| *p < 1.0)
    }

    /// The ball gives a start when it is over.
    fn start(&self, now: Instant) -> f32 {
        let since = |at: &Instant| now.saturating_duration_since(*at).as_secs_f32() - PRESSED_FOR.as_secs_f32();
        self.stopped.as_ref().map(|s| since(&s.0) / 0.3).filter(|p| (0.0..1.0).contains(p)).map_or(0.0, |p| (std::f32::consts::PI * p).sin())
    }
}

/// The bar says it at more length, for those who read it in the terminal as well.
fn short(text: &str) -> &str {
    match text {
        "聆听中" => t("聆听中", "Listening"),
        "执行中" => t("执行中", "Working"),
        "正在转写" => t("识别中", "Transcribing"),
        "等待用户操作" => t("等待操作", "Your turn"),
        other => other,
    }
}

// ---- where everything is ----

/// In units from the top left corner of the strip.
#[derive(Clone, Debug, PartialEq)]
struct Layout {
    w: f32,
    h: f32,
    top: f32,
    text: String,
    text_w: f32,
    note: String,
    /// Left, top, width, height.
    note_at: [f32; 4],
    /// The button that opens the microphone, if there is one; and the middle of the little cross, whether or not that is to be seen.
    mic: Option<[f32; 4]>,
    cross: (f32, f32),
    /// What can be pressed, and what is written on it.
    buttons: Vec<(Press, [f32; 4], String)>,
}

/// `k`: pixels per unit; texts are measured as they will be drawn.
fn layout(l: &Look, m: &impl Measure, k: f32) -> Layout {
    if let Some(r) = &l.typing {
        let (w, h) = (if r.long { LONG } else { SHORT }, HIGH + (r.rows - 1) as f32 * r.row as f32 / k);
        let mic = l.mic.then_some([w - 7.0 - MIC, h - 7.0 - MIC, MIC, MIC]);
        return Layout { w, h, top: TOP, text: String::new(), text_w: 0.0, note: String::new(), note_at: [0.0; 4], mic, cross: (w + CROSS_AT.0, CROSS_AT.1), buttons: vec![] };
    }
    let wide = |s: &str| m.text(s, FONT * k, 1e4).0 / k;
    let (mut text, mut note) = (l.text.clone(), l.note.clone());
    // what the user has to agree to is never cut off
    if l.right == Right::Answer && wide(&text) > WIDE {
        note = std::mem::replace(&mut text, t("需要确认", "Please confirm").into());
    }
    if wide(&text) > WIDE {
        let chars: Vec<char> = text.chars().collect();
        let (mut lo, mut hi) = (0usize, chars.len());
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            let cand: String = chars[..mid].iter().copied().chain(['…']).collect();
            if wide(&cand) <= WIDE {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        text = chars[..lo].iter().copied().chain(['…']).collect();
    }
    let text_w = if text.is_empty() { 0.0 } else { wide(&text) };
    let end = WORDS + text_w;
    let (yes, no) = (t("确认", "Yes"), t("取消", "No"));
    let mut buttons = vec![];
    let mut w = match &l.right {
        _ if text.is_empty() => HIGH,
        Right::Nothing => end + 18.0,
        Right::Stop | Right::Check => end + 50.0,
        Right::Answer => end + 14.0 + 54.0 + 6.0 + 54.0 + 6.0,
        Right::Mend(b) => end + 14.0 + wide(b) + 26.0 + 6.0,
    };
    let (mut h, mut note_at) = (HIGH, [0.0; 4]);
    if !note.is_empty() {
        let (nw, nh) = m.text(&note, FONT * k, NOTE_WIDE * k);
        let (nw, nh, y) = (nw / k, (nh / k).min(NOTE_HIGH), if text.is_empty() { 11.0 } else { 41.0 });
        w = w.max(WORDS + nw + 24.0);
        h = (y + nh + 11.0).max(HIGH);
        note_at = [WORDS, y, nw + 1.0, nh];
    }
    match &l.right {
        Right::Stop => buttons.push((Press::Stop, [w - HIGH, 0.0, HIGH, HIGH], String::new())),
        Right::Answer => {
            buttons.push((Press::Yes, [w - 60.0, 6.0, 54.0, 32.0], yes.into()));
            buttons.push((Press::No, [w - 120.0, 6.0, 54.0, 32.0], no.into()));
        }
        Right::Mend(b) => {
            let bw = wide(b) + 26.0;
            buttons.push((Press::Mend, [w - bw - 6.0, 6.0, bw, 32.0], b.clone()));
        }
        Right::Nothing | Right::Check => {}
    }
    let cross = (w + if l.bare() { CROSS_ALONE } else { CROSS_AT.0 }, CROSS_AT.1);
    Layout { w, h, top: TOP, text, text_w, note, note_at, mic: None, cross, buttons }
}

impl Layout {
    /// What can be pressed, on the desktop. While the user types the strip belongs to the box they type in. `cross`: it is to be seen.
    fn areas(&self, screen: [i32; 4], k: f32, typing: bool, cross: bool) -> Vec<(Press, [i32; 4])> {
        let (x, y) = (screen[0] as f32 + (screen[2] as f32 - self.w * k) / 2.0, screen[1] as f32 + self.top * k);
        let on = |[l, t, w, h]: [f32; 4]| [(x + l * k) as i32, ((y + t * k) as i32).max(screen[1]), (x + (l + w) * k).ceil() as i32, (y + (t + h) * k).ceil() as i32];
        let whole = (if typing { Press::Field } else { Press::Ball }, on([0.0, 0.0, self.w, self.h]));
        let half = CROSS / 2.0 + 2.0;
        let cross = cross.then(|| (Press::Hide, on([self.cross.0 - half, self.cross.1 - half, 2.0 * half, 2.0 * half])));
        // easier to hit than it looks
        let mic = self.mic.map(|[l, t, w, h]| (Press::Mic, on([l - 4.0, t - 4.0, w + 8.0, h + 8.0])));
        cross.into_iter().chain(mic).chain(self.buttons.iter().map(|(p, r, _)| (*p, on(*r)))).chain([whole]).collect()
    }
}

/// Where the text is to be seen, on the desktop, in a strip with its corner here (pixels) that is so large (units): between the ball and the
/// microphone. `row`: height of a line in pixels.
fn field((x, y): (f32, f32), (w, h): (f32, f32), row: i32, k: f32) -> [i32; 4] {
    let edge = (HIGH * k - row as f32) / 2.0;
    [x + WORDS * k, y + edge, x + (w - SIDE) * k, y + h * k - edge].map(|v| v.round() as i32)
}

// ---- movement ----

/// A curve as in CSS, from 0, 0 to 1, 1.
fn curve([x1, y1, x2, y2]: [f32; 4], x: f32) -> f32 {
    let at = |a: f32, b: f32, t: f32| 3.0 * a * t * (1.0 - t).powi(2) + 3.0 * b * t * t * (1.0 - t) + t.powi(3);
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..18 {
        let mid = (lo + hi) / 2.0;
        if at(x1, x2, mid) < x { lo = mid } else { hi = mid }
    }
    at(y1, y2, (lo + hi) / 2.0)
}

const SPRING: [f32; 4] = [0.32, 1.25, 0.5, 1.0];
const EVEN: [f32; 4] = [0.45, 0.05, 0.25, 1.0];
const PLAIN: [f32; 4] = [0.25, 0.1, 0.25, 1.0];

/// So long a spring needs to come to rest.
const SWINGS: f32 = 0.62;

/// A spring that is let go, from 0 to 1 while `t` does the same: too far, back, and there.
fn swing(t: f32) -> f32 {
    let (soft, quick, s) = (0.52f32, 13.0, SWINGS * t);
    let d = quick * (1.0 - soft * soft).sqrt();
    let left = (-soft * quick * s).exp() * ((d * s).cos() + soft * quick / d * (d * s).sin());
    1.0 - left * (1.0 - t.powi(4))
}

#[derive(Clone, Copy)]
enum By {
    Curve([f32; 4]),
    Swing,
}

/// A number on its way to another.
struct Glide {
    from: f32,
    to: f32,
    since: Instant,
    secs: f32,
    by: By,
}

impl Glide {
    fn new(at: f32, secs: f32, by: [f32; 4]) -> Self {
        Self { from: at, to: at, since: Instant::now() - Duration::from_secs(9), secs, by: By::Curve(by) }
    }

    fn swinging(at: f32) -> Self {
        Self { by: By::Swing, ..Self::new(at, SWINGS, PLAIN) }
    }

    fn at(&self, now: Instant) -> f32 {
        let t = now.saturating_duration_since(self.since).as_secs_f32() / self.secs;
        if t >= 1.0 {
            return self.to;
        }
        let far = match self.by {
            By::Curve(c) => curve(c, t),
            By::Swing => swing(t),
        };
        self.from + (self.to - self.from) * far
    }

    fn go(&mut self, to: f32, now: Instant) {
        if to != self.to {
            (self.from, self.to, self.since) = (self.at(now), to, now);
        }
    }

    fn jump(&mut self, to: f32) {
        (self.from, self.to) = (to, to);
    }

    fn moves(&self, now: Instant) -> bool {
        self.from != self.to && now.saturating_duration_since(self.since).as_secs_f32() < self.secs
    }
}

// ---- drawing ----

/// Premultiplied BGRA.
#[derive(Clone)]
struct Picture {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Picture {
    fn new(w: usize, h: usize) -> Self {
        Self { w, h, px: vec![0; w * h * 4] }
    }

    /// One of the pictures that came with the program, so many pixels wide.
    fn read(png: &[u8], side: usize) -> Result<Self> {
        let mut im = image::load_from_memory(png)?.into_rgba32f();
        // edges stay clean only if colors count as much as they are solid
        for p in im.pixels_mut() {
            let a = p.0[3];
            p.0[..3].iter_mut().for_each(|c| *c *= a);
        }
        let im = image::imageops::resize(&im, side as u32, side as u32, image::imageops::FilterType::Lanczos3);
        let to = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        let px = im.pixels().flat_map(|p| {
            let a = p.0[3].clamp(0.0, 1.0);
            [to(p.0[2].min(a)), to(p.0[1].min(a)), to(p.0[0].min(a)), to(a)]
        });
        Ok(Self { w: side, h: side, px: px.collect() })
    }

    /// Light that gets weaker towards its edge, which is `r` pixels from the middle. It makes the pointer easy to find on any background.
    fn glow(r: f32) -> Self {
        let side = (2.0 * r).ceil() as usize + 2;
        let (mut p, mid) = (Self::new(side, side), side as f32 / 2.0);
        for y in 0..side {
            for x in 0..side {
                let far = ((x as f32 + 0.5 - mid).hypot(y as f32 + 0.5 - mid) / r).min(1.0);
                let a = 0.6 * (1.0 - far * far).powi(2);
                p.over(y * side + x, [SHINE.2 as f32 * a, SHINE.1 as f32 * a, SHINE.0 as f32 * a, 255.0 * a]);
            }
        }
        p
    }

    /// Lay one pixel on top; `c` is premultiplied, 0 to 255.
    fn over(&mut self, i: usize, c: [f32; 4]) {
        let p = &mut self.px[i * 4..][..4];
        let rest = 1.0 - c[3] / 255.0;
        for (p, c) in p.iter_mut().zip(c) {
            *p = (c + *p as f32 * rest).round().min(255.0) as u8;
        }
    }

    /// A shape given by the distance of a point to its edge, negative inside.
    fn fill(&mut self, [x0, y0, x1, y1]: [f32; 4], color: Rgb, alpha: f32, away: impl Fn(f32, f32) -> f32) {
        let (xs, ys) = ((x0 - 1.0).max(0.0) as usize..((x1 + 2.0).max(0.0) as usize).min(self.w), (y0 - 1.0).max(0.0) as usize..((y1 + 2.0).max(0.0) as usize).min(self.h));
        for y in ys {
            for x in xs.clone() {
                let a = (0.5 - away(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0) * alpha;
                if a > 0.0 {
                    self.over(y * self.w + x, [color.2 as f32 * a, color.1 as f32 * a, color.0 as f32 * a, 255.0 * a]);
                }
            }
        }
    }

    fn round(&mut self, r: [f32; 4], radius: f32, color: Rgb, alpha: f32) {
        self.fill([r[0], r[1], r[0] + r[2], r[1] + r[3]], color, alpha, |x, y| rounded(r, radius, x, y));
    }

    /// A line with round ends.
    fn line(&mut self, a: (f32, f32), b: (f32, f32), thick: f32, color: Rgb, alpha: f32) {
        let (r, d) = (thick / 2.0, (b.0 - a.0, b.1 - a.1));
        let around = [a.0.min(b.0) - r, a.1.min(b.1) - r, a.0.max(b.0) + r, a.1.max(b.1) + r];
        self.fill(around, color, alpha, |x, y| {
            let t = (((x - a.0) * d.0 + (y - a.1) * d.1) / (d.0 * d.0 + d.1 * d.1).max(1e-6)).clamp(0.0, 1.0);
            (x - a.0 - d.0 * t).hypot(y - a.1 - d.1 * t) - r
        });
    }

    /// Another picture on top, `side` pixels wide with its corner at `at`. `mask`: how much of it may be seen at each pixel.
    fn stamp(&mut self, p: &Picture, at: (f32, f32), side: f32, alpha: f32, mask: Option<&[u8]>) {
        if alpha <= 0.0 || side < 1.0 {
            return;
        }
        let (step, tall) = (p.w as f32 / side, side * p.h as f32 / p.w as f32);
        // Fast path for 1:1 integer-aligned blits (avoids software bilinear sampling per pixel).
        let ax = at.0.round();
        let ay = at.1.round();
        if (side - p.w as f32).abs() < 1e-3 && (at.0 - ax).abs() < 1e-3 && (at.1 - ay).abs() < 1e-3 {
            let (ox, oy) = (ax as isize, ay as isize);
            let y0 = oy.max(0) as usize;
            let y1 = (oy + p.h as isize).clamp(0, self.h as isize) as usize;
            let x0 = ox.max(0) as usize;
            let x1 = (ox + p.w as isize).clamp(0, self.w as isize) as usize;
            for y in y0..y1 {
                let sy = (y as isize - oy) as usize;
                for x in x0..x1 {
                    let sx = (x as isize - ox) as usize;
                    let k = alpha * mask.map_or(1.0, |m| m[y * self.w + x] as f32 / 255.0);
                    let src = (sy * p.w + sx) * 4;
                    let c = [p.px[src] as f32 * k, p.px[src + 1] as f32 * k, p.px[src + 2] as f32 * k, p.px[src + 3] as f32 * k];
                    self.over(y * self.w + x, c);
                }
            }
            return;
        }
        let get = |x: i32, y: i32, c: usize| if x < 0 || y < 0 || x >= p.w as i32 || y >= p.h as i32 { 0.0 } else { p.px[(y as usize * p.w + x as usize) * 4 + c] as f32 };
        for y in at.1.floor().max(0.0) as usize..((at.1 + tall).ceil().max(0.0) as usize).min(self.h) {
            for x in at.0.floor().max(0.0) as usize..((at.0 + side).ceil().max(0.0) as usize).min(self.w) {
                let (u, v) = ((x as f32 + 0.5 - at.0) * step - 0.5, (y as f32 + 0.5 - at.1) * step - 0.5);
                let (i, j, fu, fv) = (u.floor() as i32, v.floor() as i32, u - u.floor(), v - v.floor());
                let k = alpha * mask.map_or(1.0, |m| m[y * self.w + x] as f32 / 255.0);
                let c = std::array::from_fn(|c| ((get(i, j, c) * (1.0 - fu) + get(i + 1, j, c) * fu) * (1.0 - fv) + (get(i, j + 1, c) * (1.0 - fu) + get(i + 1, j + 1, c) * fu) * fv) * k);
                self.over(y * self.w + x, c);
            }
        }
    }
}

/// Distance to the edge of a rectangle with round corners (left, top, width, height), negative inside.
fn rounded([l, t, w, h]: [f32; 4], r: f32, x: f32, y: f32) -> f32 {
    let r = r.min(w / 2.0).min(h / 2.0);
    let (qx, qy) = ((x - l - w / 2.0).abs() - w / 2.0 + r, (y - t - h / 2.0).abs() - h / 2.0 + r);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// The white strip with its shadow, and how much of each pixel it covers. `r`: left, top, width, height in pixels.
fn strip(w: usize, h: usize, r: [f32; 4], k: f32, alpha: f32) -> (Picture, Vec<u8>) {
    let (mut p, mut mask) = (Picture::new(w, h), vec![0; w * h]);
    if alpha <= 0.0 {
        return (p, mask);
    }
    // how dark a blurred edge is at this distance from it
    let soft = |d: f32, blur: f32| 1.0 / (1.0 + (1.7 * d / (blur / 2.0 * k)).exp());
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let d = rounded(r, HIGH / 2.0 * k, fx, fy);
            let cover = (0.5 - d).clamp(0.0, 1.0);
            let dark = if cover >= 1.0 {
                0.0
            } else {
                let near = 0.2 * (0.5 - d + 0.5 * k).clamp(0.0, 1.0);
                let low = 0.1 * soft(rounded(r, HIGH / 2.0 * k, fx, fy - 2.0 * k), 5.0);
                let far = 0.2 * soft(rounded(r, HIGH / 2.0 * k, fx, fy - 10.0 * k), 28.0);
                1.0 - (1.0 - near) * (1.0 - low) * (1.0 - far)
            };
            let i = y * w + x;
            let under = dark * (1.0 - cover);
            let c = |s: u8| ((255.0 * cover + s as f32 * under) * alpha).round() as u8;
            p.px[i * 4..][..4].copy_from_slice(&[c(SHADE.2), c(SHADE.1), c(SHADE.0), ((cover + under) * alpha * 255.0).round() as u8]);
            mask[i] = (cover * alpha * 255.0).round() as u8;
        }
    }
    (p, mask)
}

/// The pictures that came with the program, for one scaling.
struct Pictures {
    ball: Picture,
    light: Picture,
    pen: Picture,
    ball_off: Picture,
    pen_off: Picture,
    fly: Picture,
    glow: Picture,
}

impl Pictures {
    fn new(k: f32, flying: f32) -> Result<Self> {
        let side = |u: f32| (u * k).round() as usize;
        let (home, away) = (side(FRAME + 2.0 * ROOM), side(flying * (1.0 + 2.0 * ROOM / FLYING)));
        Ok(Self {
            ball: Picture::read(include_bytes!("../assets/ball.png"), home)?,
            light: Picture::read(include_bytes!("../assets/light.png"), home)?,
            pen: Picture::read(include_bytes!("../assets/pen.png"), home)?,
            ball_off: Picture::read(include_bytes!("../assets/ball-off.png"), home)?,
            pen_off: Picture::read(include_bytes!("../assets/pen-off.png"), home)?,
            fly: Picture::read(include_bytes!("../assets/fly.png"), away)?,
            glow: Picture::glow(GLOW * flying / FLYING * k),
        })
    }
}

/// Words as a picture. Drawn on white, where they will stand, or on the color of the button.
fn words(d2: &mut D2, text: &str, w: f32, h: f32, color: Rgb, k: f32, center: bool, on: Rgb) -> Result<Picture> {
    let area = [0.0, 0.0, (w * k).ceil().max(1.0), (h * k).ceil().max(1.0)];
    let l = d2.layer(&[Draw::Text { area, text: text.into(), font: FONT * k, pad: (0.0, 0.0), center, color, plate: Some(on), alpha: 1.0 }], area)?;
    Ok(Picture { w: l.w as usize, h: l.h as usize, px: l.px })
}

// ---- windows ----

thread_local! {
    /// Where the user has pressed, while the ball takes clicks itself, and whether with the right button.
    static PRESSED: Cell<Option<(i32, i32, bool)>> = const { Cell::new(None) };
}

extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_LBUTTONDOWN | WM_RBUTTONUP => {
            let mut p = POINT::default();
            if unsafe { GetCursorPos(&mut p) }.is_ok() {
                PRESSED.set(Some((p.x, p.y, m == WM_RBUTTONUP)));
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}

/// A window that shows a picture of ours, and nothing where that is clear.
struct Glass {
    hwnd: HWND,
    dib: Option<Dib>,
    shown: bool,
    takes: bool,
}

impl Glass {
    fn new(class: PCWSTR) -> Result<Self> {
        unsafe {
            let module = GetModuleHandleW(None)?;
            // registering twice is harmless
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: class, hCursor: LoadCursorW(None, IDC_ARROW)?, ..Default::default() });
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            let hwnd = CreateWindowExW(ex, class, w!("SayHand"), WS_POPUP, 0, 0, 0, 0, None, None, Some(module.into()), None)?;
            // refused on old versions of Windows; then it would only be a small thing in our screenshots
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            Ok(Self { hwnd, dib: None, shown: false, takes: false })
        }
    }

    /// Whether clicks stop here.
    fn take_clicks(&mut self, yes: bool) {
        if std::mem::replace(&mut self.takes, yes) != yes {
            unsafe {
                let ex = GetWindowLongW(self.hwnd, GWL_EXSTYLE);
                SetWindowLongW(self.hwnd, GWL_EXSTYLE, if yes { ex & !(WS_EX_TRANSPARENT.0 as i32) } else { ex | WS_EX_TRANSPARENT.0 as i32 });
            }
        }
    }

    fn show(&mut self, p: &Picture, at: (i32, i32), alpha: f32) -> Result<()> {
        let (w, h) = (p.w as i32, p.h as i32);
        if self.dib.as_ref().is_none_or(|d| d.w < w || d.h < h) {
            let old = self.dib.as_ref().map_or((0, 0), |d| (d.w, d.h));
            self.dib = Some(Dib::new(old.0.max((w + 127) / 128 * 128), old.1.max((h + 127) / 128 * 128))?);
        }
        let dib = self.dib.as_ref().expect("made above");
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: (255.0 * alpha.clamp(0.0, 1.0)) as u8, AlphaFormat: AC_SRC_ALPHA as u8 };
        unsafe {
            for (y, row) in p.px.chunks_exact(p.w * 4).enumerate() {
                std::ptr::copy_nonoverlapping(row.as_ptr(), dib.bits.add(y * dib.w as usize * 4), row.len());
            }
            UpdateLayeredWindow(self.hwnd, None, Some(&POINT { x: at.0, y: at.1 }), Some(&SIZE { cx: w, cy: h }), Some(dib.dc), Some(&POINT::default()), COLORREF(0), Some(&blend), ULW_ALPHA)?;
            if !std::mem::replace(&mut self.shown, true) {
                SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW)?;
            }
        }
        Ok(())
    }

    fn shift(&self, at: (i32, i32)) {
        let _ = unsafe { SetWindowPos(self.hwnd, None, at.0, at.1, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
    }

    fn hide(&mut self) {
        if std::mem::take(&mut self.shown) {
            let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
        }
    }
}

impl Drop for Glass {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

// ---- the pointer ----

/// Our pointer while it is not in the ball.
struct Flight {
    glass: Glass,
    /// Where the work has it.
    at: Option<(i32, i32)>,
    /// When it left the ball, and how far from there the work began.
    off: (Instant, (f32, f32)),
    /// On its way home: since when, and from where.
    leaving: Option<(Instant, (f32, f32))>,
    tapped: Option<Instant>,
    busy: Instant,
    stays: bool,
    /// So long after the last thing it did it goes home by itself, unless a task is going on.
    rest: Duration,
    size: f32,
    /// What was drawn last: scaling and whether it was plain.
    plain: Option<f32>,
}

impl Flight {
    fn new(size: f32, rest: Duration) -> Result<Self> {
        let now = Instant::now();
        // the window with our marks goes right under the one of this class
        Ok(Self { glass: Glass::new(w!("sayhand pointer"))?, at: None, off: (now, (0.0, 0.0)), leaving: None, tapped: None, busy: now, stays: false, rest, size, plain: None })
    }

    /// It is not in the ball.
    fn out(&self) -> bool {
        self.at.is_some()
    }

    /// `home`: where its tip is while it is in the ball, on the desktop.
    fn go(&mut self, x: i32, y: i32, home: (f32, f32)) {
        let now = Instant::now();
        self.busy = now;
        if self.at.is_none() || self.leaving.is_some() {
            let from = self.leaving.take().map_or(home, |l| self.on_the_way(l, home, now).0);
            self.off = (now, (from.0 - x as f32, from.1 - y as f32));
        }
        self.at = Some((x, y));
    }

    fn on_the_way(&self, (since, from): (Instant, (f32, f32)), home: (f32, f32), now: Instant) -> ((f32, f32), f32) {
        let t = (now.saturating_duration_since(since).as_secs_f32() / HOME).min(1.0);
        let s = curve(EVEN, t);
        ((from.0 + (home.0 - from.0) * s, from.1 + (home.1 - from.1) * s), t)
    }

    /// Where it is seen, and how far along on its way home.
    fn seen(&self, home: (f32, f32), now: Instant) -> Option<((f32, f32), f32)> {
        let at = self.at?;
        if let Some(l) = self.leaving {
            return Some(self.on_the_way(l, home, now));
        }
        let left = 1.0 - curve([0.2, 0.7, 0.3, 1.0], (now.saturating_duration_since(self.off.0).as_secs_f32() / CATCH_UP).min(1.0));
        Some(((at.0 as f32 + self.off.1.0 * left, at.1 as f32 + self.off.1.1 * left), 0.0))
    }

    fn moves(&self, now: Instant) -> bool {
        self.at.is_some() && (self.leaving.is_some() || self.tapped.is_some() || now.saturating_duration_since(self.off.0).as_secs_f32() < CATCH_UP)
    }

    fn leave(&mut self, home: (f32, f32), now: Instant) {
        if self.leaving.is_none() && let Some((at, _)) = self.seen(home, now) {
            self.leaving = Some((now, at));
        }
    }

    /// Show it where it is now. True: it has arrived in the ball.
    fn draw(&mut self, pics: &Pictures, k: f32, home: (f32, f32), now: Instant) -> bool {
        if self.leaving.is_none() && !self.stays && self.at.is_some() && now.saturating_duration_since(self.busy) > self.rest {
            self.leave(home, now);
        }
        let Some((at, t)) = self.seen(home, now) else { return false };
        if t >= 1.0 {
            self.glass.hide();
            (self.at, self.leaving, self.tapped, self.plain) = (None, None, None, None);
            return true;
        }
        let tap = self.tapped.map(|t| now.saturating_duration_since(t).as_secs_f32() / TAP).filter(|t| *t < 1.0);
        if tap.is_none() {
            self.tapped = None;
        }
        let (side, light) = (pics.fly.w as f32, pics.glow.w as f32);
        // the light goes beyond the picture of the pointer
        let more = ((light - side) / 2.0).max(0.0).ceil();
        // it grows into the size it has in the ball
        let grown = 1.0 + (FRAME / self.size - 1.0) * t;
        let press = tap.map_or(1.0, |t| if t < 0.4 { 0.9 } else { 1.0 });
        let unit = side / (self.size + 2.0 * ROOM * self.size / FLYING);
        let tip = (ROOM / FLYING + TIP) * self.size * unit;
        let whole = (side * (FRAME / self.size).max(1.0) + 2.0 * more).ceil() as usize + 2;
        let corner = ((at.0 - tip * grown - more).floor(), (at.1 - tip * grown - more).floor());
        let place = (corner.0 as i32, corner.1 as i32);
        if tap.is_none() && t == 0.0 && self.plain == Some(k) && self.glass.shown {
            self.glass.shift(place);
            return false;
        }
        let mut p = Picture::new(whole, whole);
        let hot = if t == 0.0 { ((tip * grown).ceil() + more, (tip * grown).ceil() + more) } else { (at.0 - corner.0, at.1 - corner.1) };
        // it goes out on the way home
        let mid = (hot.0 + (side / 2.0 - tip) * grown, hot.1 + (side / 2.0 - tip) * grown);
        p.stamp(&pics.glow, (mid.0 - light / 2.0, mid.1 - light / 2.0), light, 1.0 - t, None);
        if let Some(t) = tap {
            let r = 24.0 * self.size / FLYING * unit * (0.25 + 0.75 * curve(PLAIN, t));
            p.fill([hot.0 - r, hot.1 - r, hot.0 + r, hot.1 + r], INK, 0.45 * (1.0 - t), |x, y| (x - hot.0).hypot(y - hot.1) - r);
        }
        let s = grown * press;
        p.stamp(&pics.fly, (hot.0 - tip * s, hot.1 - tip * s), side * s, 1.0, None);
        let _ = self.glass.show(&p, place, 1.0);
        self.plain = (tap.is_none() && t == 0.0).then_some(k);
        false
    }
}

// ---- all of it together ----

enum Cmd {
    At(i32, i32),
    Press,
    Stay,
    Leave,
    Told(Front),
    Engine(Engine),
    /// Size of the pointer, and after how long it goes home.
    Pointer(u32, Duration),
    Hint(String),
    Pressed(Press),
    /// What the user types needs so much room, and what they have typed.
    Room(Room),
    Typed(Option<String>),
    Hide(bool),
    /// It comes from here on the desktop, so large: middle and side of its picture.
    From((f32, f32), f32),
    Quit,
}

/// The ball. It is there until `quit`.
#[derive(Clone)]
pub struct Ball(Sender<Cmd>);

impl Pointer for Ball {
    fn at(&self, x: i32, y: i32) {
        let _ = self.0.send(Cmd::At(x, y));
    }
    fn press(&self) {
        let _ = self.0.send(Cmd::Press);
    }
    fn stay(&self) {
        let _ = self.0.send(Cmd::Stay);
    }
    fn leave(&self) {
        let _ = self.0.send(Cmd::Leave);
    }
    // it is told more than this by the face
    fn bar(&self, _: Option<Bar>) {}
}

impl Ball {
    /// `buttons`: where the hook finds out what can be pressed. `wish` hears what the user wants.
    pub fn start(buttons: StopButton, wish: impl Fn(Wish) + Send + 'static) -> Result<Self> {
        let ((tx, rx), (up_tx, up)) = (channel(), channel());
        let own = tx.clone();
        std::thread::spawn(move || match Stage::new(buttons, own, Box::new(wish)) {
            Ok(s) => {
                let _ = up_tx.send(Ok(()));
                s.serve(rx)
            }
            Err(e) => drop(up_tx.send(Err(e))),
        });
        up.recv().context("小球的线程退出")??;
        Ok(Self(tx))
    }

    pub fn told(&self, f: Front) {
        let _ = self.0.send(Cmd::Told(f));
    }

    pub fn engine(&self, e: Engine) {
        let _ = self.0.send(Cmd::Engine(e));
    }

    pub fn pointer(&self, size: u32, rest: Duration) {
        let _ = self.0.send(Cmd::Pointer(size, rest));
    }

    /// How to begin, for a moment.
    pub fn hint(&self, text: &str) {
        let _ = self.0.send(Cmd::Hint(text.into()));
    }

    /// The hook has found out that the user means this.
    pub fn pressed(&self, p: Press) {
        let _ = self.0.send(Cmd::Pressed(p));
    }

    /// Only while nothing goes on; it comes out whenever somebody is listened to.
    pub fn hide(&self, yes: bool) {
        let _ = self.0.send(Cmd::Hide(yes));
    }

    /// Fly to the place at the top from a window that shows it large: middle and side of the picture there, in pixels.
    pub fn from(&self, mid: (f32, f32), side: f32) {
        let _ = self.0.send(Cmd::From(mid, side));
    }

    pub fn quit(&self) {
        let _ = self.0.send(Cmd::Quit);
    }
}

struct Stage {
    own: Sender<Cmd>,
    wish: Box<dyn Fn(Wish)>,
    buttons: StopButton,
    d2: D2,
    glass: Glass,
    flight: Flight,
    state: State,
    screen: [i32; 4],
    k: f32,
    pictures: Pictures,
    look: Option<Look>,
    layout: Layout,
    // what moves
    wide: Glide,
    high: Glide,
    top: Glide,
    /// How white the strip is, how grey the ball, how much of the words is to be seen.
    white: Glide,
    grey: Glide,
    ink: Glide,
    /// How much the ball breathes, and in how many seconds in or out.
    stir: Glide,
    breath: f32,
    out: bool,
    born: Instant,
    /// What was drawn last is what is to be seen as long as nothing changes.
    rests: bool,
    /// The strip as it was drawn last, and for what.
    strip: Option<([f32; 6], Picture, Vec<u8>)>,
    /// The words as pictures: text, note, and those on the buttons.
    drawn: Vec<(Picture, [f32; 2])>,
    typing: Option<TypeBox>,
    /// The mouse is on it, so the little cross is there; and how much of that is to be seen.
    over: bool,
    cross: Glide,
    /// When the strip got longer (or higher) under what is typed.
    wobbled: Option<(Instant, bool)>,
    /// The buttons were there before the words changed, so they do not come anew with them.
    steady: bool,
    /// On its way from a window: since when, from where, how large, and what is drawn meanwhile.
    comes: Option<(Instant, (f32, f32), f32, Picture)>,
}

impl Stage {
    fn new(buttons: StopButton, own: Sender<Cmd>, wish: Box<dyn Fn(Wish)>) -> Result<Self> {
        let [x0, y0, x1, y1] = display((0, 0));
        let k = scaling((0, 0));
        let state = State { face: Face::default(), engine: Engine::Off, note: None, done: None, hint: None, trouble: None, typing: None, last: String::new(), stopped: None, hidden: false };
        let d2 = D2::new()?;
        let layout = layout(&Look::ball(Pose::Rest), &d2, k);
        Ok(Self {
            own,
            wish,
            buttons,
            d2,
            glass: Glass::new(w!("sayhand ball"))?,
            flight: Flight::new(FLYING, Duration::from_secs(4))?,
            state,
            screen: [x0, y0, x1 - x0, y1 - y0],
            k,
            pictures: Pictures::new(k, FLYING)?,
            look: None,
            layout,
            wide: Glide::swinging(HIGH),
            high: Glide::swinging(HIGH),
            top: Glide::new(-HIGH - 8.0, 0.42, SPRING),
            white: Glide::new(0.0, 0.24, PLAIN),
            grey: Glide::new(0.0, 0.3, PLAIN),
            ink: Glide::new(0.0, 0.3, PLAIN),
            stir: Glide::new(0.0, 0.3, PLAIN),
            breath: 0.8,
            out: false,
            born: Instant::now(),
            rests: true,
            strip: None,
            drawn: vec![],
            typing: None,
            over: false,
            cross: Glide::swinging(0.0),
            wobbled: None,
            steady: false,
            comes: None,
        })
    }

    fn serve(mut self, rx: Receiver<Cmd>) {
        loop {
            let now = Instant::now();
            let (quick, lively) = (self.hurries(now), self.moves(now));
            // the last picture of a movement is drawn at once; breathing needs fewer pictures; without anything that moves it only looks now and then whether the mouse is on it
            let wait = if quick || !self.rests { Duration::ZERO } else if lively { Duration::from_millis(33) } else { self.state.next(now).unwrap_or(Duration::MAX).min(Duration::from_millis(if self.flight.out() || self.glass.takes { 60 } else if self.glass.shown { 80 } else { 250 })) };
            let mut next = match rx.recv_timeout(wait) {
                Ok(c) => Some(c),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            while let Some(c) = next {
                if matches!(c, Cmd::Quit) {
                    return;
                }
                self.on(c);
                next = rx.try_recv().ok();
            }
            let mut m = MSG::default();
            while unsafe { PeekMessageW(&mut m, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&m) };
            }
            if let Some((x, y, right)) = PRESSED.take()
                && let Some(p) = self.buttons.at(x, y)
            {
                self.on(Cmd::Pressed(if right { Press::Menu } else { p }));
            }
            self.settle();
            self.hover();
            self.draw();
            if quick {
                // one picture for each the screen shows
                if unsafe { DwmFlush() }.is_err() {
                    std::thread::sleep(Duration::from_millis(16));
                }
            }
        }
    }

    /// Something is on its way from one place to another.
    fn hurries(&self, now: Instant) -> bool {
        [&self.wide, &self.high, &self.top, &self.white, &self.grey, &self.ink, &self.stir, &self.cross].iter().any(|g| g.moves(now)) || self.flight.moves(now)
            || self.comes.is_some()
            || self.wobble(now) != (0.0, 0.0)
            || self.state.pushed(now).is_some()
            || self.state.start(now) > 0.0
    }

    fn moves(&self, now: Instant) -> bool {
        self.hurries(now) || self.look.as_ref().is_some_and(|l| matches!(l.pose, Pose::Hear | Pose::Think))
    }

    fn on(&mut self, c: Cmd) {
        let now = Instant::now();
        match c {
            Cmd::At(x, y) => self.flight.go(x, y, self.home(now)),
            Cmd::Press => (self.flight.busy, self.flight.tapped) = (now, Some(now)),
            Cmd::Stay => {
                self.flight.stays = true;
                // it turns round
                if self.flight.leaving.is_some() && let Some((x, y)) = self.flight.at {
                    self.flight.go(x, y, self.home(now));
                }
            }
            Cmd::Leave => {
                self.flight.stays = false;
                self.flight.leave(self.home(now), now);
            }
            Cmd::Told(f) => {
                if let Front::Face(Face { place: Some((screen, k)), .. }) = &f {
                    self.move_to(*screen, *k);
                }
                // whoever says something about itself is there
                if matches!(f, Front::Face(_)) && self.state.engine == Engine::Starting {
                    self.state.engine = Engine::On;
                }
                self.state.told(f);
            }
            Cmd::Engine(e) => {
                if e != Engine::On {
                    self.state.face = Face::default();
                    self.flight.stays = false;
                    self.flight.leave(self.home(now), now);
                }
                self.state.engine = e;
            }
            Cmd::Pointer(size, rest) => {
                self.flight.rest = rest;
                let flying = FLYING * size as f32 / USUAL;
                if flying != self.flight.size && let Ok(p) = Pictures::new(self.k, flying) {
                    (self.pictures, self.flight.size, self.flight.plain) = (p, flying, None);
                }
            }
            Cmd::Hint(text) => self.state.hint = Some((text, now)),
            Cmd::Pressed(Press::Ball) => self.type_now(),
            Cmd::Pressed(Press::Stop) => {
                self.stop_typing();
                self.state.stop(now);
                self.flight.stays = false;
                self.flight.leave(self.home(now), now);
            }
            Cmd::Hide(yes) => {
                self.state.hidden = yes;
                if yes {
                    self.state.stopped = None;
                }
            }
            Cmd::From(mid, side) => {
                // as large as it is there, so that nobody sees a difference
                let read = |png: &[u8]| Picture::read(png, side.round() as usize);
                if let (Ok(mut p), Ok(pen)) = (read(include_bytes!("../assets/ball.png")), read(include_bytes!("../assets/pen.png"))) {
                    let side = p.w as f32;
                    p.stamp(&pen, (0.0, 0.0), side, 1.0, None);
                    // the ball is not in the middle of its picture
                    let off = ((ROOM + MID * FRAME) / (FRAME + 2.0 * ROOM) - 0.5) * side;
                    self.comes = Some((now, (mid.0 + off, mid.1 + off), side, p));
                }
            }
            // the one who works opens it
            Cmd::Pressed(Press::Mic) => self.stop_typing(),
            Cmd::Pressed(Press::Hide) if self.state.typing.is_some() => self.stop_typing(),
            Cmd::Pressed(p) => {
                let what = self.state.trouble.filter(|_| p == Press::Mend && self.state.engine == Engine::On);
                if what.is_some() {
                    self.state.trouble = None;
                }
                (self.wish)(what.map_or(Wish::Press(p), |x| Wish::Mend(x.0)));
            }
            Cmd::Room(r) => {
                if let Some(was) = self.state.typing.replace(r) {
                    self.wobbled = Some((now, r.long != was.long));
                } else {
                    self.state.typing = None;
                }
            }
            Cmd::Typed(line) => {
                self.stop_typing();
                if let Some(line) = line {
                    (self.wish)(Wish::Line(line));
                }
            }
            Cmd::Quit => {}
        }
    }

    fn type_now(&mut self) {
        if self.state.typing.is_some() || self.state.engine != Engine::On {
            return;
        }
        let own = self.own.clone();
        let hint = if self.state.face.live && self.state.face.mic { t("说话或输入", "Talk or type") } else { t("输入", "Type") };
        let (k, wide) = (self.k, self.screen[2] as f32 / self.k - 24.0);
        let sizes = Sizes { short: ((SHORT - WORDS - SIDE) * k) as i32, long: ((LONG.min(wide) - WORDS - SIDE) * k) as i32, rows: ROWS };
        let at = (self.screen[0] + self.screen[2] / 2 + ((WORDS - SHORT / 2.0) * k) as i32, self.screen[1] + ((TOP + 12.0) * k) as i32);
        let said = move |s| {
            let _ = own.send(match s {
                Said::Room(r) => Cmd::Room(r),
                Said::Line(l) => Cmd::Typed(l),
            });
        };
        match type_box::open(at, sizes, FONT * k, hint, said) {
            Ok((b, room)) => (self.typing, self.state.typing) = (Some(b), Some(room)),
            Err(e) => self.state.told(Front::Note(format!("{e:#}"))),
        }
    }

    fn stop_typing(&mut self) {
        (self.typing, self.state.typing) = (None, None);
    }

    /// Onto another display, or one that has changed.
    fn move_to(&mut self, screen: [i32; 4], k: f32) {
        if screen == self.screen && k == self.k {
            return;
        }
        self.stop_typing();
        if k != self.k {
            let Ok(p) = Pictures::new(k, self.flight.size) else { return };
            (self.pictures, self.k, self.flight.plain) = (p, k, None);
        }
        self.screen = screen;
        (self.strip, self.look) = (None, None);
    }

    /// Where the corner of the strip is on the desktop now, and how large it is in units.
    fn place(&self, now: Instant) -> ((f32, f32), (f32, f32)) {
        let (w, h) = (self.wide.at(now).max(HIGH), self.high.at(now).max(HIGH));
        ((self.screen[0] as f32 + (self.screen[2] as f32 - w * self.k) / 2.0, self.screen[1] as f32 + self.top.at(now) * self.k), (w, h))
    }

    /// How much the strip is squeezed from above and below, and from the sides.
    fn wobble(&self, now: Instant) -> (f32, f32) {
        let Some((since, longer)) = self.wobbled else { return (0.0, 0.0) };
        let t = now.saturating_duration_since(since).as_secs_f32() / WOBBLE;
        let d = if t < 1.0 { 1.5 * (std::f32::consts::TAU * t).sin() * (1.0 - t) } else { 0.0 };
        if longer { (d, 0.0) } else { (0.0, d) }
    }

    /// The little cross is there while the mouse is on the ball or on what stands beside it.
    fn hover(&mut self) {
        let may = self.look.is_some() && self.comes.is_none() && (self.state.typing.is_some() || self.state.idle());
        let mut p = POINT::default();
        let over = may && unsafe { GetCursorPos(&mut p) }.is_ok() && self.layout.areas(self.screen, self.k, false, true).iter().any(|(_, [x0, y0, x1, y1])| (*x0..*x1).contains(&p.x) && (*y0..*y1).contains(&p.y));
        if over != std::mem::replace(&mut self.over, over) {
            self.cross.go(if over { 1.0 } else { 0.0 }, Instant::now());
            self.rests = false;
            self.touchable();
        }
    }

    /// Tell the hook where the buttons are.
    fn touchable(&self) {
        let Some(look) = &self.look else { return self.buttons.set_all(vec![]) };
        self.buttons.set_all(self.layout.areas(self.screen, self.k, look.typing.is_some(), self.over));
    }

    /// Where the tip of the pointer is while it is in the ball.
    fn home(&self, now: Instant) -> (f32, f32) {
        let k = self.k;
        let x = self.screen[0] as f32 + (self.screen[2] as f32 - self.wide.at(now) * k) / 2.0;
        let y = self.screen[1] as f32 + self.top.at(now).max(-HIGH) * k;
        (x + (LEFT + TIP * FRAME) * k, y + ((HIGH / 2.0 - MID * FRAME) + TIP * FRAME) * k)
    }

    /// Find out what is to be seen now, and set in motion what is different.
    fn settle(&mut self) {
        let now = Instant::now();
        // it is not in two places
        let Some(look) = self.state.look(now).filter(|_| self.comes.is_none()) else {
            if self.look.take().is_some() {
                self.stop_typing();
                self.glass.hide();
                self.top.jump(-HIGH - 8.0);
                self.over = false;
                self.cross.jump(0.0);
                self.touchable();
            }
            return;
        };
        self.glass.take_clicks(self.state.engine != Engine::On);
        if self.look.as_ref() == Some(&look) {
            return;
        }
        let l = layout(&look, &self.d2, self.k);
        let same_words = self.look.is_some() && (&l.text, &l.note, &l.buttons) == (&self.layout.text, &self.layout.note, &self.layout.buttons);
        self.wide.go(l.w, now);
        self.high.go(l.h, now);
        self.top.go(l.top, now);
        self.white.go(if look.bare() { 0.0 } else { 1.0 }, now);
        self.grey.go(if look.pose == Pose::Off { 1.0 } else { 0.0 }, now);
        self.stir.go(if matches!(look.pose, Pose::Hear | Pose::Think) { 1.0 } else { 0.0 }, now);
        match look.pose {
            Pose::Hear => self.breath = 0.34,
            Pose::Think => self.breath = 0.8,
            _ => {}
        }
        if !same_words {
            self.drawn = self.write(&l).unwrap_or_default();
            self.ink.jump(0.0);
            self.ink.go(1.0, now);
        }
        let kinds = |l: &Layout| (l.mic.is_some(), l.buttons.iter().map(|b| b.0).collect::<Vec<_>>());
        self.steady = self.look.as_ref().is_some_and(|was| was.typing.is_some() == look.typing.is_some()) && kinds(&l) == kinds(&self.layout);
        (self.layout, self.look) = (l, Some(look));
        (self.strip, self.rests) = (None, false);
        self.touchable();
    }

    /// The words of this layout as pictures, and where they go in units.
    fn write(&mut self, l: &Layout) -> Result<Vec<(Picture, [f32; 2])>> {
        let (k, mut all) = (self.k, vec![]);
        let line = self.d2.text("字", FONT * k, 1e4).1 / k;
        if !l.text.is_empty() {
            all.push((words(&mut self.d2, &l.text, l.text_w + 1.0, line, INK, k, false, WHITE)?, [WORDS, (HIGH - line) / 2.0]));
        }
        if !l.note.is_empty() {
            let [x, y, w, h] = l.note_at;
            all.push((words(&mut self.d2, &l.note, w, h, if l.text.is_empty() { INK } else { SUB }, k, false, WHITE)?, [x, y]));
        }
        for (p, [x, y, w, h], text) in l.buttons.iter().filter(|b| !b.2.is_empty()) {
            let (color, on) = if *p == Press::No { (INK, SOFT) } else { (WHITE, DARK) };
            all.push((words(&mut self.d2, text, w - 16.0, line, color, k, true, on)?, [x + 8.0, y + (h - line) / 2.0]));
        }
        Ok(all)
    }

    fn draw(&mut self) {
        let now = Instant::now();
        if self.arrive(now) {
            return;
        }
        let home = self.home(now);
        let back = self.flight.draw(&self.pictures, self.k, home, now);
        let was = std::mem::replace(&mut self.out, self.flight.out());
        let (rested, moving) = (self.rests, self.moves(now));
        self.rests = !moving;
        let Some(look) = self.look.clone() else { return };
        if let (Some(b), Some(r)) = (&self.typing, &look.typing) {
            let (corner, size) = self.place(now);
            b.show(field(corner, size, r.row, self.k));
        }
        if rested && !moving && !back && was == self.out {
            return;
        }
        let (p, at) = self.picture(&look, now);
        let _ = self.glass.show(&p, at, 1.0);
    }

    /// The ball on its way from a window to its place. False: it is there.
    fn arrive(&mut self, now: Instant) -> bool {
        let Some((since, from, side, p)) = &self.comes else { return false };
        let k = self.k;
        let t = now.saturating_duration_since(*since).as_secs_f32() / ARRIVES;
        let to = (self.screen[0] as f32 + self.screen[2] as f32 / 2.0 + (LEFT + MID * FRAME - HIGH / 2.0) * k, self.screen[1] as f32 + (TOP + HIGH / 2.0) * k);
        if t >= 1.0 {
            self.comes = None;
            // right where it has come to
            self.top.jump(TOP);
            self.wide.jump(HIGH);
            return false;
        }
        let e = curve([0.5, 0.0, 0.16, 1.0], t);
        let size = side + ((FRAME + 2.0 * ROOM) * k - side) * e;
        // the middle of the ball is not that of its picture
        let mid = (ROOM + MID * FRAME) / (FRAME + 2.0 * ROOM) * size;
        let at = (from.0 + (to.0 - from.0) * e - mid, from.1 + (to.1 - from.1) * e - mid);
        let corner = (at.0.floor(), at.1.floor());
        let mut out = Picture::new(size.ceil() as usize + 2, size.ceil() as usize + 2);
        out.stamp(p, (at.0 - corner.0, at.1 - corner.1), size, 1.0, None);
        let _ = self.glass.show(&out, (corner.0 as i32, corner.1 as i32), 1.0);
        true
    }

    /// The strip with everything on it, and where its corner goes on the desktop.
    fn picture(&mut self, look: &Look, now: Instant) -> (Picture, (i32, i32)) {
        let k = self.k;
        let ((left, _), (w, h)) = self.place(now);
        let top = self.top.at(now);
        let (white, grey, ink) = (self.white.at(now).clamp(0.0, 1.0), self.grey.at(now).clamp(0.0, 1.0), self.ink.at(now).clamp(0.0, 1.0));
        // the window is a little larger than the strip, for the shadow; its corner is on a whole pixel
        let corner = ((left - SHADOW * k).floor(), self.screen[1] as f32 + ((top - TOP) * k).floor());
        let size = (((w + 2.0 * SHADOW) * k).ceil() as usize + 1, ((h + TOP + SHADOW) * k).ceil() as usize + 1);
        let (x, y) = (left - corner.0, self.screen[1] as f32 + top * k - corner.1);
        let key = [size.0 as f32, size.1 as f32, x, y, w * k, white];
        let (flat, thin) = self.wobble(now);
        if self.wobbled.is_some_and(|(since, _)| now.saturating_duration_since(since).as_secs_f32() >= WOBBLE) {
            self.wobbled = None;
        }
        if self.strip.as_ref().is_none_or(|s| s.0 != key || self.high.moves(now) || self.wobbled.is_some()) {
            let (p, mask) = strip(size.0, size.1, [x + thin * k, y + flat * k, (w - 2.0 * thin) * k, (h - 2.0 * flat) * k], k, white);
            self.strip = Some((key, p, mask));
        }
        let (_, base, mask) = self.strip.as_ref().expect("made above");
        let mut p = base.clone();
        // what is at the right end moves along with it
        let shift = w - self.layout.w;
        let there = if self.steady { white } else { white * ink };
        for (press, [bx, by, bw, bh], text) in &self.layout.buttons {
            let (bx, by, bw, bh) = (x + (bx + shift) * k, y + by * k, bw * k, bh * k);
            if text.is_empty() {
                let (cx, cy) = (bx + bw / 2.0, by + bh / 2.0);
                // it goes in when it is pressed, and turns dark
                let pushed = self.state.pushed(now);
                let (r, s) = if pushed.is_some() { (10.5 * k, 3.6 * k) } else { (12.0 * k, 4.0 * k) };
                if let Some(t) = pushed {
                    let wave = (12.0 + 8.0 * curve(PLAIN, t)) * k;
                    p.fill([cx - wave - k, cy - wave - k, cx + wave + k, cy + wave + k], INK, 0.4 * (1.0 - t), |x, y| ((x - cx).hypot(y - cy) - wave).abs() - 0.8 * k);
                }
                p.round([cx - r, cy - r, 2.0 * r, 2.0 * r], r, if pushed.is_some() { DARK } else { SOFT }, there);
                p.round([cx - s, cy - s, 2.0 * s, 2.0 * s], 1.6 * k, if pushed.is_some() { WHITE } else { INK }, there);
            } else {
                p.round([bx, by, bw, bh], bh / 2.0, if *press == Press::No { SOFT } else { DARK }, white * ink);
            }
        }
        if look.right == Right::Check {
            let (cx, cy) = (x + (w - HIGH / 2.0) * k, y + HIGH / 2.0 * k);
            let at = |dx: f32, dy: f32| (cx + dx * k, cy + dy * k);
            p.line(at(-5.5, 0.5), at(-1.5, 4.5), 2.0 * k, INK, ink);
            p.line(at(-1.5, 4.5), at(5.5, -4.0), 2.0 * k, INK, ink);
        }
        if let Some([mx, my, side, _]) = self.layout.mic {
            let mid = (x + (mx + shift + side / 2.0) * k, y + (my + h - self.layout.h + side / 2.0) * k);
            let r = side / 2.0 * k;
            p.round([mid.0 - r, mid.1 - r, 2.0 * r, 2.0 * r], r, SOFT, there);
            sign(&mut p, mid, side / 33.0 * k, INK, there);
        }
        let fixed = self.layout.buttons.iter().filter(|b| !b.2.is_empty()).count();
        let from = self.drawn.len().saturating_sub(fixed);
        for (i, (t, [tx, ty])) in self.drawn.iter().enumerate() {
            let tx = if i >= from { tx + shift } else { *tx };
            p.stamp(t, ((x + tx * k).round(), (y + ty * k).round()), t.w as f32, ink, Some(mask));
        }
        // the ball breathes while it listens, and while it thinks with the pointer in it
        let stir = if self.out && look.pose == Pose::Think { 0.0 } else { self.stir.at(now) };
        let size = 1.0 + 0.035 * stir * (std::f32::consts::PI * (now - self.born).as_secs_f32() / self.breath).sin() - 0.09 * self.state.start(now);
        let side = self.pictures.ball.w as f32;
        let mid = (x + (LEFT + MID * FRAME) * k, y + HIGH / 2.0 * k);
        let mut at = (mid.0 - (ROOM + MID * FRAME) * k * size, mid.1 - (ROOM + MID * FRAME) * k * size);
        if size == 1.0 {
            at = (at.0.round(), at.1.round());
        }
        let pics = &self.pictures;
        p.stamp(&pics.ball, at, side * size, 1.0, None);
        if self.out && look.pose == Pose::Think {
            // light goes through it while the pointer is away at work
            p.stamp(&pics.light, at, side * size, 0.5 - 0.5 * (std::f32::consts::TAU * (now - self.born).as_secs_f32() / 1.7).cos(), None);
        }
        p.stamp(&pics.ball_off, at, side * size, grey, None);
        if !self.out {
            p.stamp(&pics.pen, at, side * size, 1.0, None);
            p.stamp(&pics.pen_off, at, side * size, grey, None);
        }
        let cross = self.cross.at(now);
        if cross > 0.01 {
            let (cx, cy) = (x + (self.layout.cross.0 + shift) * k, y + self.layout.cross.1 * k);
            let (alpha, s) = (cross.clamp(0.0, 1.0), (0.5 + 0.5 * cross) * k);
            let disc = |p: &mut Picture, r: f32, color, alpha, down: f32| p.round([cx - r, cy - r + down, 2.0 * r, 2.0 * r], r, color, alpha);
            disc(&mut p, CROSS / 2.0 * s + 2.5 * k, SHADE, 0.1 * alpha, 1.2 * k);
            disc(&mut p, CROSS / 2.0 * s + 1.5 * k, WHITE, alpha, 0.0);
            disc(&mut p, CROSS / 2.0 * s, SLATE, alpha, 0.0);
            let d = 3.0 * s;
            p.line((cx - d, cy - d), (cx + d, cy + d), 1.6 * s, WHITE, alpha);
            p.line((cx + d, cy - d), (cx - d, cy + d), 1.6 * s, WHITE, alpha);
        }
        (p, (corner.0 as i32, corner.1 as i32))
    }
}

/// A microphone, 11 units wide and 17 high.
fn sign(p: &mut Picture, (cx, cy): (f32, f32), k: f32, color: Rgb, alpha: f32) {
    let (half, line) = (3.0 * k, 0.7 * k);
    let head = [cx - half, cy - 8.0 * k, 2.0 * half, 10.0 * k];
    p.fill([head[0] - k, head[1] - k, head[0] + head[2] + k, head[1] + head[3] + k], color, alpha, |x, y| rounded(head, half, x, y).abs() - line);
    let (r, y) = (5.5 * k, cy - 0.5 * k);
    p.fill([cx - r - k, y - k, cx + r + k, y + r + k], color, alpha, |px, py| ((px - cx).hypot(py - y) - r).abs().max(y - py) - line);
    p.line((cx, y + r), (cx, y + r + 3.0 * k), 2.0 * line, color, alpha);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every character as wide as the letters are high.
    struct Even;

    impl Measure for Even {
        fn text(&self, text: &str, font: f32, max_w: f32) -> (f32, f32) {
            let w = text.chars().count() as f32 * font;
            (w.min(max_w), (w / max_w).ceil().max(1.0) * font * 1.6)
        }
    }

    fn state(face: Face) -> State {
        State { face, engine: Engine::On, note: None, done: None, hint: None, trouble: None, typing: None, last: String::new(), stopped: None, hidden: false }
    }

    fn bar(text: &str, stop: bool, moves: bool) -> Option<Bar> {
        Some(Bar { text: text.into(), stop, moves, screen: [0, 0, 1920, 1080], scale: 1.0 })
    }

    fn look(face: Face) -> Look {
        state(face).look(Instant::now()).unwrap()
    }

    #[test]
    fn each_state_has_its_look() {
        let live = Face { live: true, open: true, up: true, mic: true, ..Default::default() };
        assert_eq!(look(live.clone()), Look::words("聆听中", Right::Stop, Pose::Rest), "and no button for the microphone");
        assert_eq!(look(Face { hears: true, ..live.clone() }).pose, Pose::Hear);
        assert!(look(Face { up: false, mic: false, ..live.clone() }).bare(), "still connecting");
        assert_eq!(look(Face { open: false, up: false, mic: false, ..live.clone() }), Look::ball(Pose::Off), "switched off");
        let l = look(Face { open: true, up: true, ..Default::default() });
        assert!(l.bare() && l.pose == Pose::Rest, "with a key to talk there is only the ball");
        let l = look(Face { open: true, up: true, hears: true, mic: true, ..Default::default() });
        assert_eq!((l.text.as_str(), &l.right, l.pose), ("聆听中", &Right::Stop, Pose::Hear), "until the key is held");
        let types = |face: Face| State { typing: Some(Room { long: false, rows: 1, row: 19 }), ..state(face) }.look(Instant::now()).unwrap().mic;
        assert!(types(Face { mic: false, ..live.clone() }) && !types(live.clone()), "while they type the microphone can be opened, if it is not open");
        assert!(!types(Face { typed_only: true, open: true, up: true, ..Default::default() }), "and if there is somebody who writes down what is said");
        assert_eq!(look(Face::default()), Look::ball(Pose::Off), "and it is grey while that is paused");
        let l = look(Face { bar: bar("执行中", true, true), ..live.clone() });
        assert_eq!((l.text.as_str(), &l.right, l.pose), ("执行中", &Right::Stop, Pose::Think));
        let l = look(Face { bar: bar("比较显卡价格", true, false), paused: true, named: true, ..live.clone() });
        assert!(l.text == "比较显卡价格" && l.pose == Pose::Off && !l.note.is_empty(), "interrupted, the task stays");
        assert_eq!(look(Face { bar: bar("正在转写", false, true), up: true, open: true, ..Default::default() }).text, "识别中");
        let l = look(Face { question: Some("发送给王明？".into()), bar: bar("执行中", true, false), ..live.clone() });
        assert_eq!((l.text.as_str(), l.right), ("发送给王明？", Right::Answer));
        assert_eq!(look(Face { lost: true, open: false, up: false, mic: false, ..live }).right, Right::Mend("连接".into()));
    }

    #[test]
    fn done_and_notes_go_away_by_themselves() {
        let now = Instant::now();
        let mut s = state(Face { open: true, up: true, bar: bar("整理照片", true, true), named: true, ..Default::default() });
        s.told(Front::Face(s.face.clone()));
        s.told(Front::Done);
        s.told(Front::Face(Face { open: true, up: true, ..Default::default() }));
        let l = s.look(now).unwrap();
        assert_eq!((l.text.as_str(), l.right), ("整理照片", Right::Check));
        assert!(s.next(now).is_some_and(|d| d <= DONE_STAYS + Duration::from_millis(50)));
        assert!(s.look(now + DONE_STAYS * 2).unwrap().bare());
        s.told(Front::Note("麦克风已静音".into()));
        assert_eq!(s.look(now + DONE_STAYS * 2).unwrap().note, "麦克风已静音");
        assert!(s.look(now + NOTE_STAYS * 2).unwrap().bare());
        s.engine = Engine::Off;
        assert_eq!(s.look(now), None);
    }

    #[test]
    fn whoever_is_listened_to_sees_the_ball() {
        let now = Instant::now();
        let live = Face { live: true, open: true, up: true, mic: true, ..Default::default() };
        let mut s = State { hidden: true, ..state(live.clone()) };
        assert!(s.look(now).is_some_and(|l| l.text == "聆听中") && s.idle());
        s.told(Front::Face(Face { open: false, up: false, mic: false, ..live.clone() }));
        assert_eq!(s.look(Instant::now()), None, "it is gone as soon as nobody listens, and says nothing about it");
        s.told(Front::Face(Face { bar: bar("查资料", true, true), ..live }));
        assert!(s.look(now).is_some() && !s.idle(), "and there while something is done");
    }

    #[test]
    fn a_trouble_can_be_mended_and_goes_with_the_next_words() {
        use crate::config::Api;
        let now = Instant::now();
        let mut s = state(Face { open: true, up: true, ..Default::default() });
        s.told(Front::Trouble(Some(Trouble::Money(Api::DeepSeek))));
        let l = s.look(now).unwrap();
        assert_eq!((l.text.as_str(), l.right, l.pose), ("DeepSeek 余额不足", Right::Mend("充值".into()), Pose::Off));
        assert!(s.next(now).is_some());
        s.told(Front::Face(Face { open: true, up: true, hears: true, mic: true, ..Default::default() }));
        assert_eq!(s.look(now).unwrap().text, "聆听中");
        s.told(Front::Trouble(Some(Trouble::Budget)));
        assert_eq!(s.look(now).unwrap().right, Right::Nothing, "nothing to press");
        assert!(s.look(now + TROUBLE_STAYS * 2).unwrap().text != Trouble::Budget.text());
    }

    #[test]
    fn a_question_is_never_cut_off() {
        let long = "把这封有三个附件的邮件发送给王明、李雷和韩梅梅，并抄送给整个部门";
        let l = layout(&Look::words(long, Right::Answer, Pose::Rest), &Even, 1.0);
        assert_eq!((l.text.as_str(), l.note.as_str()), ("需要确认", long));
        assert!(l.h > HIGH && l.note_at[2] <= NOTE_WIDE + 1.0);
        let l = layout(&Look::words(long, Right::Stop, Pose::Rest), &Even, 1.0);
        assert!(l.text.ends_with('…') && l.text_w <= WIDE && l.note.is_empty());
    }

    #[test]
    fn buttons_are_where_they_are_drawn() {
        for k in [1.0, 1.5] {
            let screen = [1920, 0, 2560, 1440];
            let l = layout(&Look::words("发送？", Right::Answer, Pose::Rest), &Even, k);
            let b = StopButton::default();
            b.set_all(l.areas(screen, k, false, false));
            let (left, mid) = (1920.0 + (2560.0 - l.w * k) / 2.0, ((TOP + HIGH / 2.0) * k) as i32);
            let at = |u: f32| b.at((left + u * k) as i32, mid);
            assert_eq!(at(20.0), Some(Press::Ball));
            assert_eq!(at(l.w - 30.0), Some(Press::Yes));
            assert_eq!(at(l.w - 90.0), Some(Press::No));
            assert_eq!((at(-4.0), at(l.w + 4.0)), (None, None));
            assert_eq!(b.at((left + 20.0 * k) as i32, ((TOP + HIGH) * k) as i32 + 3), None, "what is below belongs to other programs");
        }
        // the little cross is at the upper right corner, above the button that stops everything
        let l = layout(&Look::words("聆听中", Right::Stop, Pose::Rest), &Even, 1.0);
        let areas = l.areas([0, 0, 1920, 1080], 1.0, false, true);
        assert_eq!(areas.iter().map(|a| a.0).collect::<Vec<_>>(), [Press::Hide, Press::Stop, Press::Ball]);
        let corner = |a: &[(Press, [i32; 4])]| (a[0].1[2] - a.last().unwrap().1[2], a[0].1[1] - a.last().unwrap().1[1]);
        assert!(areas[1].1[2] == areas[2].1[2] && areas[0].1[0] < areas[1].1[2] && corner(&areas).0 > 0);
        let listens = corner(&areas);
        // where the user types lies inside the strip, and beside the microphone, however much they have typed
        for (long, rows) in [(false, 1), (true, 1), (true, 5)] {
            let l = layout(&Look { typing: Some(Room { long, rows, row: 19 }), mic: true, ..Look::ball(Pose::Rest) }, &Even, 1.0);
            assert_eq!(corner(&l.areas([0, 0, 1920, 1080], 1.0, true, true)), listens, "in the same place while they type");
            let areas = l.areas([0, 0, 1920, 1080], 1.0, true, false);
            let f = field((960.0 - l.w / 2.0, TOP), (l.w, l.h), 19, 1.0);
            assert!(areas[0].0 == Press::Mic && f[2] <= areas[0].1[0]);
            assert!(areas[1].0 == Press::Field && f[0] > areas[1].1[0] && f[1] > areas[1].1[1] && f[3] < areas[1].1[3]);
            assert!((f[3] - f[1] - 19 * rows as i32).abs() <= 1, "every line is to be seen: {f:?}");
        }
    }

    #[test]
    fn curves_begin_and_end_where_they_should() {
        for c in [SPRING, EVEN, PLAIN] {
            assert!(curve(c, 0.0).abs() < 0.01 && (curve(c, 1.0) - 1.0).abs() < 0.01);
        }
        assert!((1..100).any(|i| curve(SPRING, i as f32 / 100.0) > 1.005), "it swings a little too far");
        assert!(swing(0.0).abs() < 0.001 && (swing(1.0) - 1.0).abs() < 0.001);
        let most = (1..100).map(|i| swing(i as f32 / 100.0)).fold(0.0, f32::max);
        assert!((1.08..1.25).contains(&most), "a spring: {most}");
        let mut g = Glide::new(44.0, 0.4, PLAIN);
        let now = Instant::now();
        assert!(!g.moves(now));
        g.go(200.0, now);
        assert!(g.moves(now) && g.at(now) < 45.0 && g.at(now + Duration::from_secs(1)) == 200.0);
    }

    #[test]
    fn the_strip_is_white_with_a_soft_shadow() {
        let (p, mask) = strip(200, 130, [40.0, 12.0, 120.0, 44.0], 1.0, 1.0);
        let px = |x: usize, y: usize| &p.px[(y * 200 + x) * 4..][..4];
        assert_eq!((px(100, 34), mask[34 * 200 + 100]), (&[255; 4][..], 255));
        let (near, far) = (px(100, 60)[3], px(100, 95)[3]);
        assert!((20..110).contains(&near) && far < near && px(3, 3)[3] < 8, "{near} {far}");
        assert!(strip(20, 20, [0.0, 0.0, 20.0, 20.0], 1.0, 0.0).0.px.iter().all(|v| *v == 0));
    }

    #[test]
    fn the_pictures_are_there_and_clean() {
        let p = Pictures::new(1.0, FLYING).unwrap();
        for (name, p) in [("ball", &p.ball), ("light", &p.light), ("pen", &p.pen), ("ball off", &p.ball_off), ("pen off", &p.pen_off), ("fly", &p.fly)] {
            assert!(p.px.as_chunks::<4>().0.iter().all(|c| c[..3].iter().all(|v| *v <= c[3])), "{name} is premultiplied");
            assert!(p.px.as_chunks::<4>().0.iter().any(|c| c[3] == 255), "{name}");
        }
        // the tip of the pointer in the ball is where it flies to
        let (side, tip) = (p.pen.w, ((ROOM + TIP * FRAME) as usize, (ROOM + TIP * FRAME) as usize));
        assert!(p.pen.px[((tip.1 + 3) * side + tip.0 + 3) * 4 + 3] > 200);
        assert!(p.pen.px[((tip.1 - 4) * side + tip.0 - 4) * 4 + 3] < 40);
    }

    /// Every state on a light and a dark desktop, to look at: target/ball-<scaling>.png
    #[test]
    #[ignore]
    fn every_state_as_a_picture() {
        std::thread::spawn(|| {
            unsafe {
                use windows::Win32::System::StationsAndDesktops::*;
                let d = CreateDesktopW(w!("sayhand-ball-look"), None, None, DESKTOP_CONTROL_FLAGS(0), GENERIC_ALL.0, None).unwrap();
                SetThreadDesktop(d).unwrap();
            }
            let live = Face { live: true, open: true, up: true, mic: true, ..Default::default() };
            let held = Face { open: true, up: true, ..Default::default() };
            let faces = [
                ("listens", live.clone()),
                ("hears", Face { hears: true, ..live.clone() }),
                ("writes", Face { bar: bar("正在转写", false, true), ..held.clone() }),
                ("works", Face { bar: bar("执行中", true, true), ..live.clone() }),
                ("task", Face { bar: bar("查找决策模型排行榜", true, true), named: true, ..live.clone() }),
                ("interrupted", Face { bar: bar("查找决策模型排行榜", true, false), named: true, paused: true, ..live.clone() }),
                ("waits", Face { bar: bar("等待用户操作", true, false), ..live.clone() }),
                ("asks", Face { question: Some("清空回收站？".into()), ..live.clone() }),
                ("asks at length", Face { question: Some("把这封有三个附件的邮件发送给王明、李雷和韩梅梅，并抄送给整个部门".into()), ..live.clone() }),
                ("lost", Face { open: false, up: false, lost: true, ..live.clone() }),
                ("off", Face { open: false, up: false, ..live.clone() }),
                ("with a key", held.clone()),
                ("paused with a key", Face::default()),
            ];
            for k in [1.0f32, 1.5, 2.0] {
                let mut s = Stage::new(StopButton::default(), channel().0, Box::new(|_| {})).unwrap();
                s.move_to([0, 0, (460.0 * k) as i32, (110.0 * k) as i32], k);
                let (cw, ch) = ((460.0 * k) as u32, (110.0 * k) as u32);
                let mut all = image::RgbImage::new(cw * 2, ch * (faces.len() as u32 + 8));
                let mut row = 0;
                let mut take = |s: &mut Stage| {
                    s.settle();
                    std::thread::sleep(Duration::from_millis(520));
                    s.settle();
                    let look = s.look.clone().unwrap();
                    let (p, at) = s.picture(&look, Instant::now());
                    for (column, back) in [[238.0, 241.0, 245.0], [34.0, 40.0, 52.0]].into_iter().enumerate() {
                        for y in 0..ch {
                            for x in 0..cw {
                                let (px, py) = (x as i32 - at.0, y as i32 - at.1);
                                let c = if px >= 0 && py >= 0 && px < p.w as i32 && py < p.h as i32 { p.px[(py as usize * p.w + px as usize) * 4..][..4].try_into().unwrap() } else { [0u8; 4] };
                                let rest = 1.0 - c[3] as f32 / 255.0;
                                let to = |i: usize, b: f32| (c[i] as f32 + b * rest).round().min(255.0) as u8;
                                all.put_pixel(column as u32 * cw + x, row * ch + y, image::Rgb([to(2, back[0]), to(1, back[1]), to(0, back[2])]));
                            }
                        }
                    }
                    row += 1;
                };
                for (_, face) in &faces {
                    s.on(Cmd::Engine(Engine::Starting));
                    s.on(Cmd::Told(Front::Face(face.clone())));
                    if face.bar.as_ref().is_some_and(|b| b.moves) {
                        s.on(Cmd::At(10, 100));
                    }
                    s.out = s.flight.out();
                    take(&mut s);
                    s.flight.at = None;
                    s.out = false;
                }
                s.on(Cmd::Told(Front::Face(live.clone())));
                s.on(Cmd::Told(Front::Done));
                take(&mut s);
                s.state.done = None;
                s.on(Cmd::Told(Front::Note("找到 3 个排行榜，都打开了。".into())));
                take(&mut s);
                s.state.note = None;
                s.on(Cmd::Engine(Engine::Trouble { text: "未能启动".into(), button: "重试".into(), why: "未找到麦克风".into() }));
                take(&mut s);
                s.state.engine = Engine::On;
                s.over = true;
                s.cross.jump(1.0);
                s.state.face = live.clone();
                take(&mut s);
                s.state.face = Face { open: false, up: false, mic: false, ..live.clone() };
                s.state.typing = Some(Room { long: false, rows: 1, row: (19.0 * k) as i32 });
                take(&mut s);
                s.state.typing = Some(Room { long: true, rows: 2, row: (19.0 * k) as i32 });
                take(&mut s);
                s.state.typing = None;
                take(&mut s);
                s.state.trouble = Some((Trouble::Money(crate::config::Api::DeepSeek), Instant::now()));
                take(&mut s);
                all.save(format!("target/ball-{k}.png")).unwrap();
            }
        })
        .join()
        .unwrap();
    }

    /// With real windows, so it has to be started on a desktop of its own; it does nothing on the one the user sees. There Windows refuses the
    /// focus, and takes two seconds each time.
    #[test]
    #[ignore]
    fn what_is_typed_beside_the_ball_arrives() {
        use windows::Win32::System::StationsAndDesktops::*;
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::*;
        let mut name = [0u16; 64];
        unsafe {
            let d = GetThreadDesktop(GetCurrentThreadId()).unwrap();
            GetUserObjectInformationW(HANDLE(d.0), UOI_NAME, Some(name.as_mut_ptr().cast()), 128, None).unwrap();
        }
        assert!(!String::from_utf16_lossy(&name).starts_with("Default"), "not where the user is");
        let (tx, rx) = channel();
        let ball = Ball::start(StopButton::default(), move |w| drop(tx.send(w))).unwrap();
        ball.engine(Engine::Starting);
        ball.told(Front::Face(Face { live: true, open: true, up: true, ..Default::default() }));
        let until = |f: &dyn Fn() -> Option<HWND>| {
            (0..100).find_map(|_| {
                std::thread::sleep(Duration::from_millis(50));
                f()
            })
        };
        let line = || unsafe { FindWindowExW(FindWindowW(w!("sayhand line"), None).ok(), None, w!("EDIT"), None) }.ok();
        let send = |e, m, c: usize| unsafe { PostMessageW(Some(e), m, WPARAM(c), LPARAM(1)) }.unwrap();
        for said in ["打开计算器", "OK, 123", "一", "二", "三"] {
            ball.pressed(Press::Ball);
            let e = until(&line).expect("the line opens");
            assert!(until(&|| crate::type_box::is_open().then(HWND::default)).is_some());
            for c in said.encode_utf16() {
                send(e, WM_CHAR, c as usize);
            }
            send(e, WM_KEYDOWN, 0x0D);
            assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Wish::Line(l) if l == said));
            assert!(until(&|| line().map_or(Some(HWND::default()), |_| None)).is_some(), "and closes");
        }
        // a long text gets more room, and then one line more at a time
        ball.pressed(Press::Ball);
        let e = until(&line).unwrap();
        let size = |e| unsafe {
            let mut r = RECT::default();
            GetClientRect(e, &mut r).unwrap();
            (r.right, r.bottom)
        };
        let short = size(e);
        let typed = |n: usize| {
            (0..n).for_each(|_| send(e, WM_CHAR, '字' as usize));
            std::thread::sleep(Duration::from_millis(400));
            size(e)
        };
        assert_eq!(typed(3), short);
        let long = typed(8);
        assert!(long.0 > 2 * short.0 && long.1 == short.1, "{short:?} {long:?}");
        assert_eq!(typed(20), (long.0, 2 * long.1));
        assert_eq!(typed(200), (long.0, ROWS as i32 * long.1), "after that it scrolls");
        send(e, WM_KEYDOWN, 0x0D);
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Wish::Line(l) if l.chars().count() == 231));
        assert!(until(&|| line().map_or(Some(HWND::default()), |_| None)).is_some());
        // Esc says nothing
        ball.pressed(Press::Ball);
        let e = until(&line).unwrap();
        send(e, WM_CHAR, 'x' as usize);
        send(e, WM_KEYDOWN, 0x1B);
        assert!(until(&|| (line().is_none() && !crate::type_box::is_open()).then(HWND::default)).is_some());
        assert!(rx.try_recv().is_err());
        ball.quit();
    }

    #[test]
    fn the_pointer_leaves_the_ball_and_comes_back() {
        std::thread::spawn(|| unsafe {
            use windows::Win32::System::StationsAndDesktops::*;
            let d = CreateDesktopW(w!("sayhand-ball-test"), None, None, DESKTOP_CONTROL_FLAGS(0), GENERIC_ALL.0, None).unwrap();
            SetThreadDesktop(d).unwrap();
            let mut f = Flight::new(FLYING, Duration::from_secs(4)).unwrap();
            let pics = Pictures::new(1.0, FLYING).unwrap();
            let (home, now) = ((960.0, 30.0), Instant::now());
            assert!(!f.out());
            f.go(500, 600, home);
            let (at, _) = f.seen(home, f.off.0).unwrap();
            assert!((at.0 - home.0).hypot(at.1 - home.1) < 1.0, "it comes out of the ball: {at:?}");
            assert_eq!(f.seen(home, now + Duration::from_secs(1)).unwrap().0, (500.0, 600.0), "and is where the work is soon after");
            f.stays = true;
            assert!(!f.draw(&pics, 1.0, home, now + Duration::from_secs(60)) && f.leaving.is_none(), "as long as the task goes on it stays");
            f.stays = false;
            assert!(!f.draw(&pics, 1.0, home, now + Duration::from_secs(61)) && f.leaving.is_some());
            assert!(f.draw(&pics, 1.0, home, now + Duration::from_secs(63)) && !f.out());
        })
        .join()
        .unwrap();
    }
}
