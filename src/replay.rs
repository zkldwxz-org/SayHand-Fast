//! What a place on the screen has looked like during the last seconds, for a model that only gets a picture now and then. Kept in memory
//! only, and nothing of it leaves the PC unless the model asks for that place.
//!
//! No pictures are stored. For every moment at which something moved there are the squares that moved, as they had been until then; put
//! back one after the other onto the picture of now, they show any earlier moment.
use crate::frame::{Frame, TILE, differs};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// How far back it goes, and how much memory it may take.
pub const MEMORY: Duration = Duration::from_secs(20);
const BYTES: usize = 96 << 20;
/// What comes and goes within this time counts as one moment.
const EVERY: Duration = Duration::from_millis(100);
/// A look that is gone again after this time is part of a movement. Of a square that keeps moving one look is kept in every `RARELY`, or a
/// wallpaper that moves would fill the memory in a second.
const FLEETING: Duration = Duration::from_millis(150);
const RARELY: Duration = Duration::from_secs(1);
/// A square with more looks than these moves all the time, and says nothing about what came and went.
const MANY: usize = 12;
/// So many looks of a place are shown at most, side by side.
const LOOKS: usize = 5;
/// A look has to differ from the others in more pixels than these: a blinking caret does not count, a small icon does.
const OTHER: usize = 150;
/// So many pixels are compared at most, spread evenly.
const SAMPLES: usize = 32_000;
const GAP: u32 = 8;
/// Of so many places where something came and went as well is told, without a picture.
const ELSEWHERE: usize = 3;

struct Moment {
    /// Until then it looked like this.
    until: Instant,
    /// The squares, and their pixels row by row; at the edge of the screen they are smaller.
    squares: Vec<(usize, Box<[u8]>)>,
}

#[derive(Default)]
pub struct Replay {
    moments: VecDeque<Moment>,
    bytes: usize,
    /// Nothing is known any more of the time before this.
    cut: Option<Instant>,
    /// For every square, when it changed last, and when a look of it was kept last.
    last: HashMap<usize, (Instant, Instant)>,
}

/// When something was to be seen: how long ago it came and went. 0: it is there now.
type Seen = Vec<(Duration, Duration)>;

/// One look of the place.
#[derive(Debug, PartialEq)]
pub struct Look {
    pub px: Vec<u8>,
    pub seen: Seen,
}

/// The pixels of a square: left, top, right, bottom.
fn square(k: usize, (w, h): (u32, u32)) -> [usize; 4] {
    let (w, h) = (w as usize, h as usize);
    let across = w.div_ceil(TILE);
    let (x, y) = (k % across * TILE, k / across * TILE);
    [x, y, (x + TILE).min(w), (y + TILE).min(h)]
}

impl Replay {
    /// `old` has just been replaced by another picture of the same place, taken at `now`, that differs in these squares.
    pub fn note(&mut self, old: &Frame, changed: impl Iterator<Item = usize>, now: Instant) {
        let joins = self.moments.back().is_some_and(|m| now - m.until < EVERY);
        let mut m = if joins { self.moments.pop_back().expect("there is one") } else { Moment { until: now, squares: vec![] } };
        let mut had: HashSet<usize> = m.squares.iter().map(|s| s.0).collect();
        for k in changed {
            let (came, kept) = self.last.get(&k).map_or((None, None), |l| (Some(l.0), Some(l.1)));
            let within = |t: Option<Instant>, d| t.is_some_and(|t| now - t < d);
            if had.contains(&k) || within(came, FLEETING) && within(kept, RARELY) {
                self.last.entry(k).and_modify(|l| l.0 = now);
                continue;
            }
            had.insert(k);
            self.last.insert(k, (now, now));
            let [x0, y0, x1, y1] = square(k, (old.w, old.h));
            let mut px = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
            let w = old.w as usize;
            for y in y0..y1 {
                px.extend_from_slice(&old.bgra[(y * w + x0) * 4..(y * w + x1) * 4]);
            }
            self.bytes += px.len();
            m.squares.push((k, px.into()));
        }
        if !m.squares.is_empty() {
            self.moments.push_back(m);
        }
        while self.moments.len() > 1 && (self.bytes > BYTES || self.moments.front().is_some_and(|m| now - m.until > MEMORY)) {
            let old = self.moments.pop_front().expect("there are several");
            self.bytes -= old.squares.iter().map(|s| s.1.len()).sum::<usize>();
            self.cut = Some(old.until);
        }
    }

    /// Another place is on the screen now; nothing from before can be compared with it.
    pub fn clear(&mut self, now: Instant) {
        *self = Self { cut: Some(now), ..Self::default() };
    }

    /// From when on it is known how the screen looked, if one wants to know it since then.
    pub fn reaches(&self, since: Instant) -> Instant {
        self.cut.map_or(since, |c| c.max(since))
    }

    /// Where in this part of the screen something was to be seen that is not there now and was not there at the beginning either.
    /// The first place is the one to show, the others are too far from it. `all`: if there is no such thing, where something else is to be seen
    /// now than at the beginning. `leave`: squares that do not count.
    pub fn passing(&self, frame: &Frame, area: [u32; 4], since: Instant, all: bool, leave: impl Fn(usize) -> bool) -> Vec<[u32; 4]> {
        // every look of every square, the newest first
        let mut looks: HashMap<usize, Vec<&[u8]>> = HashMap::new();
        for (k, px) in self.moments.iter().rev().take_while(|m| m.until > since).flat_map(|m| &m.squares) {
            let [x0, y0, x1, y1] = square(*k, (frame.w, frame.h)).map(|v| v as u32);
            if x0 < area[2] && x1 > area[0] && y0 < area[3] && y1 > area[1] && !leave(*k) {
                looks.entry(*k).or_default().push(px);
            }
        }
        // in how many pixels two looks differ; every fourth one is compared
        let other = |a: &[u8], b: &[u8]| a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0).step_by(4).filter(|(p, q)| differs(p, q)).count() * 4;
        let (mut gone, mut new) = (HashMap::new(), HashMap::new());
        for (k, l) in looks.iter().filter(|(_, l)| l.len() <= MANY) {
            let [x0, y0, x1, y1] = square(*k, (frame.w, frame.h));
            let mut now = Vec::with_capacity((x1 - x0) * (y1 - y0) * 4);
            let w = frame.w as usize;
            for y in y0..y1 {
                now.extend_from_slice(&frame.bgra[(y * w + x0) * 4..(y * w + x1) * 4]);
            }
            let (first, between) = l.split_last().expect("there is one");
            gone.insert(*k, between.iter().map(|b| other(b, &now).min(other(b, first))).max().unwrap_or(0));
            new.insert(*k, other(first, &now));
        }
        let across = (frame.w as usize).div_ceil(TILE);
        let most = frame.w as u64 * frame.h as u64 / 6;
        let mut found = together(gone, across, most);
        if found.is_empty() && all {
            found = together(new, across, most);
        }
        // from squares to pixels
        found.into_iter().map(|on| on.map(|v| (v * TILE) as u32)).map(|[x0, y0, x1, y1]| [x0.max(area[0]), y0.max(area[1]), x1.min(area[2]), y1.min(area[3])]).collect()
    }

    /// How this part of the screen (left, top, right, bottom in pixels of `frame`, the newest picture) has looked since then, oldest first.
    /// Each look comes once, however often it was there.
    pub fn looks(&self, frame: &Frame, area: [u32; 4], since: Instant, now: Instant) -> Vec<Look> {
        let (w, h) = ((area[2] - area[0]) as usize, (area[3] - area[1]) as usize);
        let step = ((w * h) as f64 / SAMPLES as f64).sqrt().ceil().max(1.0) as usize;
        // which looks there are is found out with a few pixels; only those that are shown are put together
        let mut found: Vec<(usize, Vec<[u8; 4]>, Seen)> = vec![];
        self.walk(frame, area, since, now, |n, px, came, went| {
            let px = px.as_chunks::<4>().0;
            let few: Vec<[u8; 4]> = (0..h).step_by(step).flat_map(|y| (0..w).step_by(step).map(move |x| px[y * w + x])).collect();
            match found.iter_mut().find(|f| f.1.iter().zip(&few).filter(|(p, q)| differs(p, q)).count() * step * step <= OTHER) {
                Some((_, _, seen)) => match seen.last_mut() {
                    // nothing else was to be seen in between
                    Some(s) if s.0 == went => s.0 = came,
                    _ => seen.push((came, went)),
                },
                None => found.push((n, few, vec![(came, went)])),
            }
        });
        // oldest first, by when each was there first
        let mut all: Vec<(usize, Seen)> = found.into_iter().map(|(n, _, mut seen)| {
            seen.reverse();
            (n, seen)
        }).collect();
        all.sort_by_key(|l| std::cmp::Reverse(l.1[0].0));
        let mut out: Vec<(usize, Look)> = thin(all).into_iter().map(|(n, seen)| (n, Look { px: vec![], seen })).collect();
        let wanted: HashMap<usize, usize> = out.iter().enumerate().map(|(idx, (n, _))| (*n, idx)).collect();
        self.walk(frame, area, since, now, |n, px, _, _| {
            if let Some(&idx) = wanted.get(&n) {
                out[idx].1.px = px.to_vec();
            }
        });
        out.into_iter().map(|l| l.1).collect()
    }

    /// Goes back in time. `at(number, pixels, came, went)` is told of everything that was to be seen, the newest first.
    fn walk(&self, frame: &Frame, area: [u32; 4], since: Instant, now: Instant, mut at: impl FnMut(usize, &[u8], Duration, Duration)) {
        let [ax0, ay0, ax1, ay1] = area.map(|v| v as usize);
        let (w, row) = (frame.w as usize, (ax1 - ax0) * 4);
        let mut px = Vec::with_capacity((ay1 - ay0) * row);
        for y in ay0..ay1 {
            px.extend_from_slice(&frame.bgra[(y * w + ax0) * 4..(y * w + ax1) * 4]);
        }
        let ago = |t: Instant| now.saturating_duration_since(t);
        let (mut n, mut end) = (0, Duration::ZERO);
        for m in self.moments.iter().rev().take_while(|m| m.until > since) {
            let touches: Vec<_> = m.squares.iter().filter_map(|(k, old)| {
                let [x0, y0, x1, y1] = square(*k, (frame.w, frame.h));
                let (l, t, r, b) = (x0.max(ax0), y0.max(ay0), x1.min(ax1), y1.min(ay1));
                (l < r && t < b).then_some((old, [x0, y0, x1], [l, t, r, b]))
            }).collect();
            if touches.is_empty() {
                continue;
            }
            at(n, &px, ago(m.until), end);
            (n, end) = (n + 1, ago(m.until));
            for (old, [x0, y0, x1], [l, t, r, b]) in touches {
                for y in t..b {
                    let (from, to) = (((y - y0) * (x1 - x0) + l - x0) * 4, (y - ay0) * row + (l - ax0) * 4);
                    px[to..to + (r - l) * 4].copy_from_slice(&old[from..from + (r - l) * 4]);
                }
            }
        }
        at(n, &px, ago(self.reaches(since)), end);
    }
}

/// Squares that touch belong to one thing. The part of the screen, counted in squares, that shows the largest thing, and others with it as
/// long as it stays smaller than `most` pixels; after it the largest ones that are left out. `all`: how many pixels are different in each square.
fn together(mut all: HashMap<usize, usize>, across: usize, most: u64) -> Vec<[usize; 4]> {
    all.retain(|_, n| *n > 0);
    let mut things: Vec<(usize, [usize; 4])> = vec![];
    while let Some(&k) = all.keys().next() {
        let (mut todo, mut n, mut on) = (vec![k], 0, [usize::MAX, usize::MAX, 0, 0]);
        while let Some(k) = todo.pop() {
            let Some(here) = all.remove(&k) else { continue };
            let (x, y) = (k % across, k / across);
            n += here;
            on = [on[0].min(x), on[1].min(y), on[2].max(x + 1), on[3].max(y + 1)];
            for (x, y) in (y.saturating_sub(1)..=y + 1).flat_map(|b| (x.saturating_sub(1)..=(x + 1).min(across - 1)).map(move |a| (a, b))) {
                todo.push(y * across + x);
            }
        }
        if n > OTHER {
            things.push((n, on));
        }
    }
    things.sort_by_key(|t| (std::cmp::Reverse(t.0), t.1));
    let both = |a: [usize; 4], b: [usize; 4]| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
    let mut out: Vec<[usize; 4]> = vec![];
    for (_, on) in things {
        match out.first_mut() {
            Some(a) => {
                let c = both(*a, on);
                if ((c[2] - c[0]) * (c[3] - c[1]) * TILE * TILE) as u64 <= most { *a = c } else { out.push(on) }
            }
            None => out.push(on),
        }
    }
    out.truncate(1 + ELSEWHERE);
    out
}

/// No more than can be shown. The first and the newest stay; of the others one goes where the two that become one make up the least time.
/// So what keeps moving is thinned out evenly, and something short beside something long stays.
fn thin(mut all: Vec<(usize, Seen)>) -> Vec<(usize, Seen)> {
    let mut time: Vec<Duration> = all.iter().map(|l| l.1.iter().map(|s| s.0.saturating_sub(s.1)).sum()).collect();
    while all.len() > LOOKS {
        // the one that is there now need not be the last: it may have been there before
        let stays = |i: usize| i == 0 || all[i].1.last().is_some_and(|s| s.1.is_zero());
        let Some(i) = (0..all.len()).filter(|&i| !stays(i)).min_by_key(|&i| time[i - 1] + time[i]) else { break };
        all.remove(i);
        let t = time.remove(i);
        time[i - 1] += t;
    }
    all
}

/// The looks in one picture, each of them `size` large, side by side or one above the other, whichever is closer to a square.
/// `fits`: the largest size in which a picture of these proportions reaches the model as it was sent. Returns the pixels, their size, the
/// size to send, and whether they are side by side.
pub fn strip(looks: &[Look], (w, h): (u32, u32), fits: impl Fn(u32, u32) -> (u32, u32)) -> (Vec<u8>, (u32, u32), (u32, u32), bool) {
    let n = looks.len() as u32;
    let whole = |across: bool| if across { (n * w + (n - 1) * GAP, h) } else { (w, n * h + (n - 1) * GAP) };
    let scale = |(a, b): (u32, u32)| fits(a, b).0 as f64 / a as f64;
    // the sizes that arrive as they are sent go in steps, so a small difference means nothing
    let (beside, below) = (scale(whole(true)), scale(whole(false)));
    let across = if (beside - below).abs() < 0.1 { w <= h * 2 } else { beside > below };
    let (tw, th) = whole(across);
    let mut px = [40, 40, 40, 255].repeat((tw * th) as usize);
    for (i, l) in looks.iter().enumerate() {
        let (x, y) = if across { (i * (w + GAP) as usize, 0) } else { (0, i * (h + GAP) as usize) };
        for (r, line) in l.px.chunks_exact(w as usize * 4).enumerate() {
            let to = ((y + r) * tw as usize + x) * 4;
            px[to..to + line.len()].copy_from_slice(line);
        }
    }
    (px, (tw, th), fits(tw, th), across)
}

/// When each look was to be seen, for the model: "1) 3.0 to 2.1 s ago; 2) 2.1 to 0.4 s ago; 3) from 0.4 s ago until now".
pub fn times(looks: &[Look]) -> String {
    let s = |d: Duration| format!("{:.1}", d.as_secs_f64());
    let one = |(came, went): &(Duration, Duration)| if went.is_zero() { format!("from {} s ago until now", s(*came)) } else { format!("{} to {} s ago", s(*came), s(*went)) };
    let each = |(i, l): (usize, &Look)| {
        // something that blinks would fill the page
        let (n, some) = (l.seen.len(), l.seen.iter().rev().take(3).rev().map(one).collect::<Vec<_>>().join(", again "));
        format!("{}) {some}{}", i + 1, if n > 3 { format!(" ({n} times in all)") } else { String::new() })
    };
    looks.iter().enumerate().map(each).collect::<Vec<_>>().join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::tests::{flat, paint};
    use crate::frame::Rect;

    const AREA: [u32; 4] = [100, 100, 200, 160];

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Pictures that came at these times, each with this brightness in a box inside of `AREA`.
    fn filmed(all: &[(u64, u8)]) -> (Replay, Frame, Instant) {
        let t0 = Instant::now();
        let draw = |v: u8| {
            let mut f = flat(400, 300, 200);
            paint(&mut f, Rect { x0: 120, y0: 110, x1: 180, y1: 150 }, v);
            f
        };
        let (mut r, mut last) = (Replay::default(), draw(all[0].1));
        for &(at, v) in &all[1..] {
            let f = draw(v);
            // squares 1 to 3 of the rows 1 and 2, of 7 in a row
            r.note(&last, [8, 9, 15, 16].into_iter(), t0 + ms(at));
            last = f;
        }
        (r, last, t0)
    }

    fn middle(l: &Look) -> u8 {
        l.px[(30 * 100 + 50) * 4]
    }

    #[test]
    fn what_came_and_went_is_seen_again() {
        let (r, now, t0) = filmed(&[(0, 200), (1000, 30), (1800, 200)]);
        let l = r.looks(&now, AREA, t0, t0 + ms(3000));
        // the picture before and after is the same one
        assert_eq!(l.iter().map(middle).collect::<Vec<_>>(), [200, 30]);
        assert_eq!(l[0].seen, [(ms(3000), ms(2000)), (ms(1200), ms(0))]);
        assert_eq!(l[1].seen, [(ms(2000), ms(1200))]);
        assert_eq!(times(&l), "1) 3.0 to 2.0 s ago, again from 1.2 s ago until now; 2) 2.0 to 1.2 s ago");
        assert_eq!(l[0].px.len(), 100 * 60 * 4);
    }

    #[test]
    fn only_the_place_and_the_time_that_were_asked_for_count() {
        let (r, now, t0) = filmed(&[(0, 200), (1000, 30), (1800, 90)]);
        assert_eq!(r.looks(&now, [300, 200, 400, 300], t0, t0 + ms(3000)).len(), 1, "nothing happened there");
        let l = r.looks(&now, AREA, t0 + ms(1500), t0 + ms(3000));
        assert_eq!(l.iter().map(middle).collect::<Vec<_>>(), [30, 90], "what was before is not told");
        assert_eq!(l[0].seen, [(ms(1500), ms(1200))]);
    }

    #[test]
    fn of_something_that_keeps_moving_a_few_moments_are_enough() {
        let all: Vec<_> = (0..10u8).map(|i| (i as u64 * 300, i * 25)).collect();
        let (r, now, t0) = filmed(&all);
        let l = r.looks(&now, AREA, t0, t0 + ms(3000));
        let seen: Vec<_> = l.iter().map(middle).collect();
        assert_eq!((seen.len(), seen[0], seen[4]), (LOOKS, 0, 225), "{seen:?}");
        assert!(seen.windows(2).all(|w| w[1] > w[0] && w[1] - w[0] <= 75), "spread over the whole time: {seen:?}");
    }

    #[test]
    fn fast_changes_count_as_one_and_old_ones_are_forgotten() {
        let (r, now, t0) = filmed(&[(0, 200), (1000, 30), (1040, 60), (1080, 90)]);
        assert_eq!(r.looks(&now, AREA, t0, t0 + ms(2000)).iter().map(middle).collect::<Vec<_>>(), [200, 90]);
        assert_eq!(r.bytes, 4 * 64 * 64 * 4);
        let (r, _, _) = filmed(&[(0, 200), (1000, 30), (22_000, 90)]);
        assert_eq!((r.moments.len(), r.bytes), (1, 4 * 64 * 64 * 4));
    }

    /// Boxes on a screen of 1280x960; each picture is given by when it came and what is on it: the squares that are different then.
    fn screens(all: &[(u64, &[(Rect, u8)])]) -> (Replay, Frame, Instant) {
        let t0 = Instant::now();
        let draw = |boxes: &[(Rect, u8)]| {
            let mut f = flat(1280, 960, 200);
            boxes.iter().for_each(|b| paint(&mut f, b.0, b.1));
            f
        };
        let (mut r, mut last) = (Replay::default(), draw(all[0].1));
        for (at, boxes) in &all[1..] {
            let f = draw(boxes);
            let moved: Vec<usize> = (0..20 * 15).filter(|&k| {
                let [x0, y0, x1, y1] = square(k, (1280, 960));
                (y0..y1).any(|y| last.bgra[(y * 1280 + x0) * 4..(y * 1280 + x1) * 4] != f.bgra[(y * 1280 + x0) * 4..(y * 1280 + x1) * 4])
            }).collect();
            r.note(&last, moved.into_iter(), t0 + ms(*at));
            last = f;
        }
        (r, last, t0)
    }

    const ALL: [u32; 4] = [0, 0, 1280, 960];
    const fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect { x0, y0, x1, y1 }
    }
    const TOAST: Rect = rect(900, 800, 1250, 880);
    const PAGE: Rect = rect(100, 100, 600, 500);
    const BUTTON: Rect = rect(100, 700, 160, 730);

    #[test]
    fn what_came_and_went_is_found_without_knowing_where() {
        let toast = Some([896, 768, 1280, 896]);
        // a page that opened stays: that is on the screenshot. The message is gone
        let (r, now, t0) = screens(&[(0, &[]), (1000, &[(PAGE, 90)]), (1500, &[(PAGE, 90), (TOAST, 30)]), (2300, &[(PAGE, 90)])]);
        let find = |since, all| r.passing(&now, ALL, t0 + ms(since), all, |_| false).first().copied();
        assert_eq!(find(0, false), toast);
        assert_eq!(r.passing(&now, [0, 0, 1280, 600], t0, false, |_| false), [[0; 4]; 0], "not in this part");
        // it was there already when one begins to look: known to whoever had a picture of it then, and new to others
        assert_eq!((find(1700, false), find(1700, true)), (None, toast));
        assert_eq!((find(2500, true), find(0, true)), (None, toast), "nothing since then; and what came and went is before what is new");
        let toast = [[896, 768, 1280, 896]];
        // of one message after the other the last one stays, and the ones before count
        let (r, now, t0) = screens(&[(0, &[]), (1000, &[(TOAST, 30)]), (1400, &[(TOAST, 60)]), (1800, &[(TOAST, 90)])]);
        assert_eq!(r.passing(&now, ALL, t0, false, |_| false), toast);
        // a button that lit up far from a message: the message, and that there was something else
        let (r, now, t0) = screens(&[(0, &[]), (1000, &[(BUTTON, 90)]), (1400, &[]), (1800, &[(TOAST, 30)]), (2600, &[])]);
        assert_eq!(r.passing(&now, ALL, t0, false, |_| false), [toast[0], [64, 640, 192, 768]]);
        assert_eq!(r.passing(&now, ALL, t0, false, |k| k / 20 >= 12), [[64, 640, 192, 768]], "squares that are left out do not count");
        assert_eq!(r.passing(&now, [0, 0, 1280, 700], t0, false, |_| false), [[64, 640, 192, 700]], "no more than was asked for");
    }

    /// Something moves thirty times a second on most of the screen, and a message comes and goes beside it.
    #[test]
    fn a_wallpaper_does_not_fill_the_memory() {
        let mut all: Vec<(u64, Vec<(Rect, u8)>)> = (0..300u64).map(|i| (i * 33, vec![(rect(0, 0, 1280, 700), (i * 40 % 200) as u8)])).collect();
        for (_, boxes) in all.iter_mut().filter(|p| (3000..5000).contains(&p.0)) {
            boxes.push((TOAST, 30));
        }
        let all: Vec<_> = all.iter().map(|(t, b)| (*t, &b[..])).collect();
        let (r, now, t0) = screens(&all);
        assert_eq!(r.reaches(t0), t0, "it still knows the beginning");
        assert!(r.bytes < 60 << 20, "{}", r.bytes);
        let find = |leave: &dyn Fn(usize) -> bool| r.passing(&now, ALL, t0 + ms(2000), true, leave);
        assert_eq!(find(&|k| k < 220), [[896, 768, 1280, 896]]);
        let l = r.looks(&now, [900, 800, 1250, 880], t0, t0 + ms(10_000));
        assert_eq!(l.iter().map(|l| l.px[(40 * 350 + 100) * 4]).collect::<Vec<_>>(), [200, 30]);
        let (came, went) = l[1].seen[0];
        assert!(came.abs_diff(ms(7000)) < ms(50) && went.abs_diff(ms(5000)) < ms(50), "{:?}", l[1].seen);
    }

    #[test]
    fn squares_at_the_edge_are_smaller() {
        let t0 = Instant::now();
        let (mut r, old) = (Replay::default(), flat(400, 300, 10));
        r.note(&old, 0..35, t0 + ms(500));
        assert_eq!(r.bytes, 400 * 300 * 4);
        let l = r.looks(&flat(400, 300, 250), [0, 0, 400, 300], t0, t0 + ms(1000));
        assert!(l.len() == 2 && l[0].px == old.bgra, "the whole picture is as it was");
    }

    #[test]
    fn the_looks_stand_beside_each_other() {
        let (r, now, t0) = filmed(&[(0, 200), (1000, 30), (1800, 90)]);
        let l = r.looks(&now, AREA, t0, t0 + ms(3000));
        let (px, size, sent, across) = strip(&l, (100, 60), |w, h| (w, h));
        assert_eq!((size, sent, across), ((316, 60), (316, 60), true));
        let at = |x: usize| px[(30 * 316 + x) * 4];
        assert_eq!([at(50), at(104), at(158), at(266)], [200, 40, 30, 90]);
        // a long line of text goes one above the other
        let wide = |v: u8| Look { px: vec![v; 900 * 40 * 4], seen: vec![(ms(1), ms(0))] };
        let (_, size, _, across) = strip(&[wide(1), wide(2)], (900, 40), |w, h| if w > 1000 { (1000, h) } else { (w, h) });
        assert_eq!((size, across), ((900, 88), false));
    }
}
