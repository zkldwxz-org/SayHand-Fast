//! Notices that somebody is speaking, and where they pause. It does so by itself: there is no model in it, and nothing leaves this computer.
//! So an open microphone costs nothing as long as nobody says anything.
use crate::audio::{CHUNK, RATE, peak};
use crate::level_meter::VOICE;
use std::collections::VecDeque;
use std::time::Duration;

/// Everything here is counted in chunks of 40 ms.
pub const LENGTH: Duration = Duration::from_millis(1000 * CHUNK as u64 / RATE as u64);
/// So long a quiet place may be the end already. What was said is worth writing down then; if it was not the end, little is lost.
const TRY: usize = 4;
/// From this length on it is a pause.
const PAUSE: usize = 9;
/// The same where it is not quiet, because keys are pressed or somebody breathes: only no voice is heard any more. An "s" is shorter.
const TRY_NOISY: usize = 8;
const PAUSE_NOISY: usize = 13;
/// So many chunks with a voice in them, or nobody has said anything.
pub const WORD: usize = 3;
/// A word begins more softly than anything that is noticed, so this much from before goes along.
const BEFORE: usize = 5;
/// Whoever has not paused for so long is cut at the next short quiet place, and after `MOST` in any case.
const LONG: usize = 200;
const MOST: usize = 500;
/// The room is as loud as the quietest tenth of so many chunks; that is looked up every so many.
const ROOM: usize = 250;
const ROOM_EVERY: usize = 12;
/// What is quieter than this share of the voice is a pause.
const SOFT: f32 = 0.06;
/// While a key is held there may be no quiet moment to know the room by. What is louder than this share of the voice is never the room.
const CLEARLY: f32 = 0.15;
/// And it takes so many chunks before anything is said about the room.
const ROOM_KNOWN: usize = 25;
/// With so few chunks of a voice since the last cut nothing is cut off yet: a single short word is easily misheard. More follows, or the key
/// is let go.
const WORDS_HELD: usize = 12;
/// So much of the silence before the first word goes along.
const BEFORE_HELD: usize = 25;

#[derive(Debug, PartialEq)]
pub enum Cut {
    /// Somebody is speaking.
    Begun,
    /// They may have paused so many chunks ago, and this is what they have said since the last pause.
    Try(Vec<i16>, usize),
    /// They had not: it comes again with what follows.
    On,
    /// It was a pause, so the last try stands.
    Stands,
}

/// Since it became louder than the room.
#[derive(Default)]
struct Talk {
    /// Since the first sound of a voice.
    long: usize,
    voiced: usize,
    quiet: usize,
    /// Since the last sound of a voice.
    mute: usize,
    top: f32,
    tried: bool,
}

#[derive(Default)]
pub struct Gate {
    /// The user holds a key, so all of it is for us: nothing is left out as noise.
    held: bool,
    recent: VecDeque<f32>,
    measured: usize,
    room: f32,
    /// What is being said, with a little from before; while nobody speaks only that little.
    sound: Vec<i16>,
    talk: Option<Talk>,
}

/// A voice repeats itself 80 to 400 times a second. Neither keys nor a fan do, and hum and thumps are slower.
fn is_voice(chunk: &[i16]) -> bool {
    // a quarter of the samples is plenty for that
    const SPAN: usize = 160;
    let rate = RATE as usize / 4;
    let n = chunk.len() / 4;
    if n < SPAN + rate / 80 {
        return false;
    }
    let mut x = Vec::with_capacity(n);
    let mut sum = 0.0f32;
    for c in chunk.chunks_exact(4) {
        let v = (c[0] as f32) + (c[1] as f32) + (c[2] as f32) + (c[3] as f32);
        x.push(v);
        sum += v;
    }
    let mean = sum / n as f32;
    for v in &mut x {
        *v -= mean;
    }
    let first = &x[..SPAN];
    let own: f32 = first.iter().map(|a| a * a).sum();
    if own == 0.0 {
        return false;
    }
    // Maintain sliding-window energy incrementally as lag shifts by 1 sample.
    let mut other_e: f32 = x[2..2 + SPAN].iter().map(|a| a * a).sum();
    let mut differs = false;
    (3..=rate / 80).any(|by| {
        let out_s = x[by - 1];
        let in_s = x[by + SPAN - 1];
        other_e = (other_e - out_s * out_s + in_s * in_s).max(0.0);
        let both = (own * other_e).sqrt();
        let alike = if both > 0.0 { first.iter().zip(&x[by..by + SPAN]).map(|(a, b)| a * b).sum::<f32>() / both } else { 0.0 };
        // whatever is slow is like itself a moment later; only what was different in between has come round again
        differs |= alike < 0.5;
        differs && by >= rate / 400 && alike > 0.6
    })
}

impl Gate {
    /// For what is said while a key is held.
    pub fn held() -> Self {
        Self { held: true, ..Self::default() }
    }

    /// The next 40 ms.
    pub fn hear(&mut self, chunk: &[i16]) -> Vec<Cut> {
        let (loud, mut out) = (peak(chunk), vec![]);
        self.recent.push_back(loud);
        if self.recent.len() > ROOM {
            self.recent.pop_front();
        }
        if self.measured.is_multiple_of(ROOM_EVERY) {
            let mut all: Vec<f32> = self.recent.iter().copied().collect();
            all.sort_unstable_by(f32::total_cmp);
            self.room = match self.held {
                true if all.len() < ROOM_KNOWN => 0.0,
                true => all[all.len() / 10].min(all[all.len() - 1] * CLEARLY / 3.0),
                false => all[all.len() / 10],
            };
        }
        self.measured += 1;
        let on = VOICE.max(3.0 * self.room);
        self.sound.extend(chunk);
        if self.talk.is_none() && loud < on {
            self.keep(if self.held { BEFORE_HELD } else { BEFORE });
            return out;
        }
        let t = self.talk.get_or_insert_default();
        t.top = loud.max(t.top * 0.99);
        let noise = loud >= on.max(SOFT * t.top);
        if noise && is_voice(chunk) {
            (t.quiet, t.mute) = (0, 0);
            if std::mem::take(&mut t.tried) {
                out.push(Cut::On);
            }
            t.voiced += 1;
            if t.voiced == WORD {
                out.push(Cut::Begun);
            }
        } else {
            // once a pause is tried, only a voice ends it, and not a key
            t.quiet = if noise && !t.tried { 0 } else { t.quiet + 1 };
            t.mute += 1;
        }
        t.long += (t.voiced > 0) as usize;
        let (spoken, quiet, mute) = (t.voiced >= if self.held { WORDS_HELD } else { WORD }, t.quiet, t.mute);
        let over = quiet >= if t.long > LONG { TRY } else { PAUSE } || t.voiced > 0 && mute >= PAUSE_NOISY || t.long >= MOST;
        // whispering has no voice in it, and is meant for us all the same
        if over && self.held && !spoken {
            t.long = 0;
        }
        let over = over && (spoken || !self.held);
        if spoken && !t.tried && (quiet >= TRY || mute >= TRY_NOISY || over) {
            t.tried = true;
            out.push(Cut::Try(self.sound.clone(), if quiet >= TRY { quiet } else { mute }));
        }
        if over {
            if spoken {
                out.push(Cut::Stands);
            }
            self.talk = None;
            // nothing is written down twice
            self.keep(mute.min(BEFORE));
        } else if t.voiced == 0 && !self.held {
            // knocking and typing before the first word
            self.keep(BEFORE + 1);
        }
        out
    }

    /// The key was let go: whatever has not been cut off yet is the last piece, if there is anything in it.
    pub fn end(&mut self) -> Vec<Cut> {
        let (sound, talk) = (std::mem::take(&mut self.sound), self.talk.take());
        match talk {
            Some(t) if t.tried => vec![Cut::Stands],
            _ if self.held && crate::transcriber::speaks(&sound) => vec![Cut::Try(sound, 0), Cut::Stands],
            _ => vec![],
        }
    }

    /// Forget all but the last chunks.
    fn keep(&mut self, chunks: usize) {
        let from = self.sound.len().saturating_sub(chunks * CHUNK);
        self.sound.drain(..from);
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::transcriber::tests::speech;

    /// Something that crackles, `loud` at its loudest.
    pub fn noise(seconds: f64, loud: i16) -> Vec<i16> {
        let mut n = 12345u32;
        (0..(seconds * RATE as f64) as usize).map(|_| { n = n.wrapping_mul(1103515245).wrapping_add(12345); ((n >> 16) as i32 % (2 * loud as i32 + 1) - loud as i32) as i16 }).collect()
    }

    fn cuts(g: &mut Gate, sound: &[i16]) -> Vec<Cut> {
        sound.chunks_exact(CHUNK).flat_map(|c| g.hear(c)).collect()
    }

    fn names(all: &[Cut]) -> String {
        all.iter().map(|c| match c { Cut::Begun => 'b', Cut::Try(..) => 't', Cut::On => 'o', Cut::Stands => 's' }).collect()
    }

    #[test]
    fn pauses_are_cut_and_every_word_comes_once() {
        for room in [0, 60, 150] {
            let sound = [noise(2.0, room), speech(1.0), noise(0.24, room), speech(1.0), noise(0.8, room), speech(0.4), noise(1.0, room)].concat();
            let all = cuts(&mut Gate::default(), &sound);
            // the short gap is tried and taken back, the long one stands, and a single short word is enough
            assert_eq!(names(&all), "btotsbts", "room {room}");
            let long: Vec<f64> = all.iter().filter_map(|c| if let Cut::Try(s, _) = c { Some(s.len() as f64 / RATE as f64) } else { None }).collect();
            // with 0.2 s from before and 0.16 s of what comes after
            for (is, was) in long.iter().zip([1.0, 2.24, 0.4]) {
                assert!((is - was - 0.36).abs() < 0.13, "room {room}: {long:?}");
            }
        }
    }

    #[test]
    fn noise_is_nobody() {
        let hum: Vec<i16> = (0..RATE * 20).map(|i| ((i as f64 * std::f64::consts::TAU * 50.0 / RATE as f64).sin() * 6000.0) as i16).collect();
        // keys: a crackle of 20 ms four times a second
        let keys: Vec<i16> = (0..60).flat_map(|_| [noise(0.02, 9000), noise(0.23, 20)].concat()).collect();
        for (what, sound) in [("nothing", vec![0; RATE as usize * 5]), ("a quiet room", noise(20.0, 100)), ("a fan", noise(30.0, 3000)), ("hum", hum), ("keys", keys)] {
            assert!(cuts(&mut Gate::default(), &sound).is_empty(), "{what}");
        }
    }

    #[test]
    fn somebody_is_heard_over_a_fan_and_while_keys_are_pressed() {
        let mix = |a: Vec<i16>, b: Vec<i16>| a.iter().zip(&b).map(|(a, b)| a + b).collect::<Vec<i16>>();
        let fan = [noise(15.0, 600), mix(noise(1.0, 600), speech(1.0)), noise(1.0, 600)].concat();
        assert_eq!(names(&cuts(&mut Gate::default(), &fan)), "bts");
        // what was typed before the first word does not go along
        let keys: Vec<i16> = (0..20).flat_map(|_| [noise(0.02, 9000), noise(0.13, 20)].concat()).collect();
        let all = cuts(&mut Gate::default(), &[keys, speech(1.0), noise(1.0, 20)].concat());
        let Some(Cut::Try(s, _)) = all.iter().find(|c| matches!(c, Cut::Try(..))) else { panic!("{}", names(&all)) };
        assert!(s.len() < RATE as usize * 3 / 2, "{}", s.len());
        // and nobody waits for the end of what is typed after the last one
        let keys: Vec<i16> = (0..20).flat_map(|_| [noise(0.02, 3000), noise(0.09, 20)].concat()).collect();
        let all = cuts(&mut Gate::default(), &[noise(1.0, 20), speech(1.0), keys].concat());
        assert_eq!(names(&all), "bts");
        assert!(all.iter().any(|c| matches!(c, Cut::Try(s, ago) if *ago <= TRY_NOISY && s.len() < RATE as usize * 8 / 5)));
    }

    /// Everything that was cut off, in one.
    fn told(all: &[Cut]) -> f64 {
        let mut last = 0;
        let mut sum = 0;
        for c in all {
            match c {
                Cut::Try(s, _) => last = s.len(),
                Cut::Stands => sum += last,
                _ => {}
            }
        }
        sum as f64 / RATE as f64
    }

    #[test]
    fn with_a_key_held_nothing_is_lost() {
        for room in [0, 60, 600] {
            // the first word comes with the key, and the last one ends with it
            let sound = [speech(1.0), noise(0.6, room), speech(0.2), noise(0.6, room), speech(0.7)].concat();
            let mut g = Gate::held();
            let mut all = cuts(&mut g, &sound);
            assert_eq!(names(&all), "btsb", "room {room}: a pause after enough words is a place to cut, one after a short word is not");
            all.extend(g.end());
            assert!(names(&all).ends_with("ts"), "room {room}: {}", names(&all));
            assert!((told(&all) - sound.len() as f64 / RATE as f64).abs() < 0.45, "room {room}: {} of {}", told(&all), sound.len() as f64 / RATE as f64);
        }
        // let go in the pause: that piece is on its way already, and nothing goes twice
        let mut g = Gate::held();
        let mut all = cuts(&mut g, &[speech(1.0), noise(0.24, 20)].concat());
        all.extend(g.end());
        assert_eq!(names(&all), "bts");
        // whispering is no voice, but whoever holds the key means it
        let mut g = Gate::held();
        let mut all = cuts(&mut g, &[noise(0.4, 20), noise(1.5, 1500), noise(0.8, 20)].concat());
        all.extend(g.end());
        assert!(names(&all) == "ts" && told(&all) > 1.5, "{} {}", names(&all), told(&all));
        // nothing was said
        for quiet in [vec![], noise(2.0, 100)] {
            let mut g = Gate::held();
            let mut all = cuts(&mut g, &quiet);
            all.extend(g.end());
            assert_eq!(names(&all), "");
        }
        assert_eq!(names(&{ let mut g = Gate::default(); let mut a = cuts(&mut g, &[noise(1.0, 20), speech(0.6)].concat()); a.extend(g.end()); a }), "b", "an open microphone was closed: nobody waits for the rest");
    }

    #[test]
    fn quiet_voices_count_and_endless_talk_is_cut() {
        let soft: Vec<i16> = speech(1.0).iter().map(|v| v / 40).collect();
        assert_eq!(names(&cuts(&mut Gate::default(), &[noise(1.0, 5), soft, noise(1.0, 5)].concat())), "bts", "-43 dB");
        // after eight seconds a short gap is enough; whoever speaks is hardly heard for a moment every now and then
        let talk = |seconds: usize| [speech(0.2), noise(0.04, 5)].concat().repeat(seconds * 25 / 6);
        let sound = [noise(1.0, 5), talk(9), noise(0.2, 5), speech(1.0), noise(1.0, 5)].concat();
        assert_eq!(names(&cuts(&mut Gate::default(), &sound)), "btsbts");
        // and without any gap it does not go on for ever; nothing is lost or told twice
        let sound = [noise(1.0, 5), talk(48), noise(1.0, 5)].concat();
        let all = cuts(&mut Gate::default(), &sound);
        let long: usize = all.iter().map(|c| if let Cut::Try(s, _) = c { s.len() } else { 0 }).sum();
        assert!((long as f64 / RATE as f64 - 48.36).abs() < 0.13 && names(&all).matches('s').count() == 3, "{} {long}", names(&all));
        // but a tone that never changes is a machine: it belongs to the room before long
        let all = cuts(&mut Gate::default(), &[noise(1.0, 5), speech(60.0)].concat());
        assert_eq!(names(&all).matches('s').count(), 1, "{}", names(&all));
    }
}
