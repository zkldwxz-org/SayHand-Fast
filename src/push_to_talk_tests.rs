//! The user holds a key to talk, or types: what is asked, what waits, and what a provider that remembers nothing gets to read.
use super::*;
use crate::auth::Auth;
use crate::config::{Api, Provider, Transcribe};
use crate::transcriber::{Transcriber, tests as service};
use crate::console_input::Typed;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The same agent without Live. `transcriber`: who writes down what is said.
fn held(name: &str, transcriber: Option<Transcriber>) -> Rig {
    let mut r = rig(name);
    r.a.hearing = Hearing::Held(transcriber.map(Arc::new));
    r.a.task = Task::new(1, true);
    r
}

/// With one who writes down what is said at every pause, not word by word.
fn held_in_pieces(name: &str) -> Rig {
    held(name, Some(Transcriber::new(service::to(Api::DeepSeek, "http://127.0.0.1:9/"), Key::fake("k")).unwrap()))
}

impl Rig {
    fn type_in(&mut self, words: &str) {
        self.a.on(Ev::Typed(Typed::Line(words.into())));
    }

    /// The key goes down, without a microphone. What was said comes with `written`.
    fn press(&mut self) -> u64 {
        self.a.on_talk(false);
        let id = self.a.talk_begins(false, Some(oneshot::channel().0), None);
        self.a.on_tick();
        assert_ne!(self.tag().0, "聆听中", "not before the microphone is open");
        self.a.on(Ev::Audio(AudioEv::Level(0.1)));
        id
    }

    fn written_down(&mut self, id: u64, words: Result<&str, &str>) {
        self.a.on(Ev::Written(id, words.map(String::from).map_err(String::from), None));
    }

    fn whys(&self) -> Vec<&'static str> {
        self.a.flights.values().filter(|f| !f.quick && !f.used).map(|f| f.why).collect()
    }
}

#[tokio::test]
async fn a_typed_line_is_all_for_us_and_complete() {
    let mut r = held("typed", None);
    r.type_in("打开记事本");
    assert_eq!(r.whys(), ["speech"]);
    assert!(r.a.flights.values().any(|f| f.quick), "and the quick look at the words");
    let p = r.log();
    assert!(p.contains("打开记事本\nThat was said completely, ") && !p.contains("Silence since"), "{p}");
    // no more looks because of silence: nothing more is to come
    r.silence(5000);
    assert_eq!(r.whys(), ["speech"]);
    let id = r.flight();
    r.reply(id, Action::OpenApp { name: "记事本".into() });
    r.done(true);
    // the next sentence stands on a line of its own
    r.type_in("再写上你好");
    assert!(r.log().contains("打开记事本\n再写上你好\n"), "{}", r.log());
}

/// The key goes down, the user talks for a while, and lets go: nothing of what is being done waits for that.
#[tokio::test]
async fn the_work_goes_on_while_the_user_talks_and_the_rest_waits_for_the_words() {
    let mut r = held("goes-on", None);
    r.type_in("算一加一");
    let id = r.flight();
    let click = |x: i32| Action::Click { x, y: 100 };
    r.reply(id, click(100));
    r.reply(id, click(200));
    let before = r.a.generation.load(Ordering::Relaxed);
    let talk = r.press();
    r.reply(id, click(300));
    r.hands_done(true);
    r.a.on_tick();
    assert_eq!(r.presses(), ["click(100, 100)", "click(200, 100)"], "the next step is begun while the user talks");
    assert_eq!(r.a.generation.load(Ordering::Relaxed), before);
    assert_eq!(r.tag(), ("聆听中", true));
    // the words are there: the second step is finished, the third one is not begun, and what comes later in the answer is too late
    r.written_down(talk, Ok("算一加二"));
    assert_eq!(r.a.generation.load(Ordering::Relaxed), before, "the step at hand is not broken off");
    r.reply(id, click(400));
    r.end(id);
    r.hands_done(true);
    r.a.on_tick();
    assert!(r.presses().is_empty(), "nothing of the old plan");
    assert_eq!(r.whys().len(), 1);
    let p = r.log();
    assert!(p.contains("算一加一\n算一加二") && p.contains("click(200, 100) -> done") && p.contains("click(300, 100) -> not done: the user spoke"), "{p}");
}

#[tokio::test]
async fn questions_are_asked_while_the_user_talks_and_asked_again_with_the_words() {
    let mut r = held("asks", None);
    r.type_in("算一加一");
    let talk = r.press();
    // the answer comes while the user talks, and so does the next question
    let id = r.flight();
    r.reply(id, Action::Click { x: 100, y: 100 });
    r.done(true);
    assert_eq!((r.presses().len(), r.whys()), (1, vec!["next step"]));
    // pressed by mistake: nothing has changed
    r.written_down(talk, Err("没有听到说话"));
    r.a.on_tick();
    assert_eq!(r.whys(), ["next step"]);
    // the words are there before the answer: what is decided without them is not done
    let (old, talk) = (r.flight(), r.press());
    r.written_down(talk, Ok("算一加二"));
    assert_eq!(r.whys(), ["speech"]);
    r.reply(old, Action::Click { x: 200, y: 200 });
    assert!(r.presses().is_empty() && r.flight() > old);
    assert!(r.log().contains("算一加一\n算一加二"));
}

#[tokio::test]
async fn a_task_that_ends_while_the_user_talks_does_not_take_the_words_along() {
    let mut r = held("ends", None);
    r.type_in("打开记事本");
    let talk = r.press();
    let id = r.flight();
    r.reply(id, Action::Done);
    r.end(id);
    assert!(r.a.task.finished.is_some());
    r.a.task.finished = Some(Instant::now() - DONE_CLEAR * 3);
    r.a.on_tick();
    r.written_down(talk, Ok("再写上你好"));
    r.a.on_tick();
    assert_eq!(r.whys(), ["speech"]);
    assert!(r.a.task.finished.is_none() && r.a.task.heard.ends_with("再写上你好"));
}

#[tokio::test]
async fn the_mouse_and_the_stop_button_work_while_the_user_talks() {
    let mut r = held("takes-over", None);
    r.type_in("打开记事本");
    let id = r.flight();
    r.reply(id, Action::OpenApp { name: "记事本".into() });
    let (talk, before) = (r.press(), r.a.generation.load(Ordering::Relaxed));
    r.a.on_guard(GuardEv::Takeover(Touch::Button));
    assert!(r.a.paused.is_some() && r.a.generation.load(Ordering::Relaxed) > before, "the click counts at once");
    r.written_down(talk, Ok("不用打开了，直接写"));
    assert!(r.a.paused.is_none() && r.a.task.heard.ends_with("直接写"));
}

#[tokio::test]
async fn he_can_turn_around_and_stop_by_voice() {
    let mut r = held("turn", None);
    r.type_in("打开记事本");
    let id = r.flight();
    r.reply(id, Action::OpenApp { name: "记事本".into() });
    let before = r.a.generation.load(Ordering::Relaxed);
    let talk = r.press();
    r.written_down(talk, Ok("不对，打开计算器"));
    assert!(r.a.generation.load(Ordering::Relaxed) > before, "the step still running is broken off");
    let step = r.a.acting.as_ref().and_then(|a| a.running).unwrap();
    r.a.on_executed(Outcome { step, kind: Kind::Aborted { typed: 0 }, hurried: false, rested: false, drifted: false, started: None, acted: Instant::now() });
    assert_eq!(r.whys().len(), 1);
    // stop ends everything, and nothing is asked
    let talk = r.press();
    r.written_down(talk, Ok("停！"));
    r.a.on_tick();
    assert!(r.a.task.heard.is_empty() && r.a.flights.is_empty() && r.a.stopped);
    // the next words count again
    r.type_in("打开画图");
    assert_eq!((r.whys(), r.a.stopped), (vec!["speech"], false));
}

#[tokio::test]
async fn esc_twice_forgets_what_is_being_said() {
    let mut r = held("esc", None);
    r.type_in("打开记事本");
    let talk = r.press();
    r.a.on_guard(GuardEv::Stop);
    r.written_down(talk, Ok("打开计算器"));
    r.a.on_tick();
    assert!(r.a.flights.is_empty() && r.a.task.heard.is_empty());
    // the same with the button at the top
    r.type_in("打开记事本");
    let talk = r.press();
    r.a.on_guard(GuardEv::Halt);
    r.written_down(talk, Ok("打开计算器"));
    assert!(r.a.flights.is_empty());
}

#[tokio::test]
async fn sentences_keep_their_order() {
    let mut r = held("order", None);
    let (a, b) = (r.press(), r.press());
    r.written_down(b, Ok("写上你好"));
    assert!(r.a.task.heard.is_empty(), "the first one is still being written down");
    r.type_in("然后保存");
    r.written_down(a, Ok("打开记事本"));
    assert_eq!(r.a.task.heard, "打开记事本\n写上你好\n然后保存");
    r.a.on_tick();
    assert_eq!(r.whys().last(), Some(&"speech"));
}

#[tokio::test]
async fn a_risky_step_waits_for_a_yes() {
    let ask = |r: &mut Rig| {
        r.type_in("把这封信发出去");
        let id = r.flight();
        r.reply(id, Action::AskConfirm { what: "发送邮件".into() });
        assert!(r.a.confirm.is_some());
    };
    let mut r = held("confirm", None);
    ask(&mut r);
    let talk = r.press();
    assert!(r.a.confirm.is_some(), "the question stays while the user talks");
    r.written_down(talk, Ok("确认。"));
    assert!(r.a.confirm.is_none());
    assert_eq!(r.whys(), ["confirmed"]);
    assert!(r.log().contains(CONFIRMED), "{}", r.log());

    let mut r = held("refused", None);
    ask(&mut r);
    r.type_in("不要");
    assert!(r.a.confirm.is_none() && r.whys().is_empty() && r.log().contains("the user refused"));

    // more than a no: it has to be read
    let mut r = held("instead", None);
    ask(&mut r);
    r.type_in("不要发给他，发给小王");
    assert_eq!(r.whys(), ["speech"]);
    assert!(r.log().contains("did not confirm and said something else"));

    // the user was already talking about something else when the question came up: that is no answer to it, whatever they say
    let mut r = held("before", None);
    r.type_in("把这封信发出去");
    let (id, talk) = (r.flight(), r.press());
    r.reply(id, Action::AskConfirm { what: "发送邮件".into() });
    assert!(r.a.confirm.is_some());
    r.written_down(talk, Ok("好的"));
    assert!(r.a.confirm.is_none() && r.whys() == ["speech"] && !r.log().contains(CONFIRMED), "{}", r.log());
    assert!(r.log().contains("saying something else when the question came up"), "{}", r.log());

    // the key does the same as before
    let mut r = held("key", None);
    ask(&mut r);
    r.a.on_guard(GuardEv::Confirm);
    assert_eq!(r.whys(), ["confirmed"]);
}

#[tokio::test]
async fn after_the_user_took_over_any_sentence_goes_on() {
    let mut r = held("takeover", None);
    r.type_in("打开记事本");
    let id = r.flight();
    r.reply(id, Action::OpenApp { name: "记事本".into() });
    r.done(true);
    r.a.on_guard(GuardEv::Takeover(Touch::Button));
    assert!(r.a.paused.is_some());
    // pressed by mistake: the user still has the mouse
    let talk = r.press();
    r.written_down(talk, Err("没有听到说话"));
    r.a.on_tick();
    assert!(r.a.paused.is_some() && !r.whys().contains(&"speech"));
    r.type_in("好，接着写");
    assert!(r.a.paused.is_none());
    assert_eq!(r.whys(), ["speech"]);
}

#[tokio::test]
async fn nothing_is_asked_before_there_is_a_fresh_picture() {
    let mut r = held("picture", None);
    r.a.fresh = Some(Instant::now());
    r.type_in("打开记事本");
    r.a.on_tick();
    assert!(r.a.flights.is_empty(), "the picture is from before");
    r.a.store.push(flat(1920, 1080, 90));
    r.a.on_tick();
    assert_eq!(r.whys(), ["speech"]);
}

/// Nobody watches the screen for us: the first looks come one after another, then only when something has changed and is at rest.
#[tokio::test]
async fn a_slow_screen_is_waited_for_without_anybody_watching() {
    let mut r = held("slow", None);
    r.a.cfg.model.quick = false;
    r.type_in("等它下载完就打开");
    for _ in 0..=WAIT_LOOKS_BLIND {
        assert!(r.a.task.waiting.is_none());
        let id = r.flight();
        r.reply(id, Action::Wait { on: WaitFor::Screen });
        r.end(id);
        if r.a.task.waiting.is_none() {
            let task = r.a.task.id;
            r.a.on(Ev::ScreenWaited(task));
        }
    }
    assert!(r.a.task.waiting.is_some() && r.whys().is_empty());
    let later = |r: &mut Rig, s: u64| {
        r.a.task.waiting.as_mut().unwrap().0 -= Duration::from_secs(s);
        r.a.on_tick();
    };
    later(&mut r, 6);
    assert!(r.whys().is_empty(), "nothing has changed");
    r.a.store.push(flat(1920, 1080, 90));
    std::thread::sleep(Duration::from_millis(1100));
    later(&mut r, 1);
    assert_eq!(r.whys(), ["screen"], "after five seconds, not after eighty");
}

#[tokio::test]
async fn it_is_told_when_the_user_is_done_and_how_much_it_took() {
    let mut r = held("told", None);
    r.type_in("打开记事本");
    let id = r.flight();
    r.reply(id, Action::Done);
    r.end(id);
    assert!(r.a.task.told && r.a.task.answers == 1 && r.a.task.finished.is_some());
    // thanks end it without a question
    r.type_in("谢谢");
    assert!(r.a.flights.is_empty() && r.a.task.heard.is_empty());
}

/// From the key to the question: a recording stands in for the microphone, and a server on this PC for DeepSeek's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_key_records_until_it_is_let_go() {
    let (url, mut got) = service::stand_in(|n, _| match n {
        0..=3 => (503, "busy".into()),
        _ => (200, r#"{"request_id":"1","text":"打开记事本。","duration_ms":900}"#.into()),
    })
    .await;
    let mut r = held("record", Some(Transcriber::new(service::to(Api::DeepSeek, &url), Key::fake("k")).unwrap()));
    let file = r.dir.join("speech.wav");
    std::fs::write(&file, crate::transcriber::wav(&service::speech(3.0))).unwrap();
    r.a.opts.source = Source::Wav(file);
    let ms = Duration::from_millis;
    async fn next(r: &mut Rig) {
        let t0 = Instant::now();
        while r.a.listening() {
            assert!(t0.elapsed() < Duration::from_secs(8));
            tokio::time::sleep(Duration::from_millis(10)).await;
            while let Ok(e) = r._ev.try_recv() {
                r.a.on(e);
            }
        }
    }
    r.a.on_guard(GuardEv::Talk(true));
    tokio::time::sleep(ms(700)).await;
    while let Ok(e) = r._ev.try_recv() {
        r.a.on(e);
    }
    assert!(r.a.key_is_down() && r.a.listening_line().contains("录音"));
    r.a.on_guard(GuardEv::Talk(false));
    assert!(!r.a.key_is_down() && r.a.listening());
    next(&mut r).await;
    let first = got.recv().await.unwrap().samples;
    let seconds = first.len() as f64 / crate::audio::RATE as f64;
    assert!((0.7..1.3).contains(&seconds), "as long as the key was held, and a little for the last word: {seconds}");
    assert!(r.a.task.heard.is_empty() && r.a.unwritten.is_some(), "the service failed every time, but nothing is lost");
    // a tap sends the same again
    r.a.opts.source = Source::Wav({
        let f = r.dir.join("silence.wav");
        std::fs::write(&f, crate::transcriber::wav(&vec![0; 24000])).unwrap();
        f
    });
    r.a.on_guard(GuardEv::Talk(true));
    r.a.on_guard(GuardEv::Talk(false));
    next(&mut r).await;
    for _ in 0..4 {
        assert_eq!(got.recv().await.unwrap().samples, first);
    }
    assert_eq!((r.a.task.heard.as_str(), r.whys()), ("打开记事本。", vec!["speech"]));
    assert!(r.a.unwritten.is_none());
    // nothing was said and nothing is left: that is no sentence
    r.a.on_guard(GuardEv::Talk(true));
    r.a.on_guard(GuardEv::Talk(false));
    next(&mut r).await;
    assert_eq!(r.a.task.heard, "打开记事本。");
    // a session that was closed is opened by the key, and what is being said goes with it when it is closed again
    r.a.on_guard(GuardEv::Talk(true));
    r.a.on_guard(GuardEv::Toggle);
    assert!(r.a.session.is_none() && !r.a.listening());
}

#[tokio::test]
async fn what_is_clear_begins_while_the_user_still_talks() {
    let mut r = held_in_pieces("ahead");
    r.a.cfg.provider.ahead = true;
    let so_far = |r: &mut Rig, talk: u64, words: &str, clear: bool| {
        r.a.on(Ev::SoFar(talk, words.into()));
        r.a.on(Ev::Clear(talk, words.len(), Ok(clear)));
    };
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "嗯。那个。".into()));
    let id = r.flight();
    r.reply(id, Action::Click { x: 100, y: 100 });
    assert!(r.presses().is_empty() && r.a.acting.is_none(), "it waits until it is known whether that was enough");
    r.a.on(Ev::Clear(talk, "嗯。那个。".len(), Ok(false)));
    assert!(r.whys().is_empty() && r.presses().is_empty(), "nothing is clear yet");
    so_far(&mut r, talk, "嗯。那个。打开记事本。", true);
    assert!(r.whys() == ["speech"] && r.a.flights.values().any(|f| f.quick));
    assert!(r.log().contains("嗯。那个。打开记事本。\nThe user is still talking"), "{}", r.log());
    // one is at work by now, and hears of the rest with its next question
    r.a.on(Ev::SoFar(talk, "嗯。那个。打开记事本。写你好。".into()));
    r.a.on(Ev::Clear(talk, "嗯。那个。打开记事本。".len(), Ok(true)));
    assert!(r.a.flights.values().all(|f| f.ahead.is_none()));
    let id = *r.a.flights.iter().find(|(_, f)| !f.quick && f.ahead.is_none()).unwrap().0;
    r.reply(id, Action::OpenApp { name: "记事本".into() });
    // the rest is there: the step is finished, and what comes next is decided with all of it, which is told once
    r.written_down(talk, Ok("嗯。那个。打开记事本。写你好。换行。"));
    r.end(id);
    r.hands_done(true);
    r.a.on_tick();
    let p = r.log();
    assert!(p.contains("嗯。那个。打开记事本。写你好。换行。\nThat was said completely") && p.matches("打开记事本。").count() == 1, "{p}");
    assert!(p.contains("open_app(\"记事本\") -> done"), "{p}");
    assert_eq!(r.whys(), ["next step"]);
}

#[tokio::test]
async fn an_answer_to_the_beginning_stands_if_nothing_followed() {
    let mut r = held_in_pieces("ahead-all");
    r.a.cfg.provider.ahead = true;
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "打开记事本。".into()));
    let id = r.flight();
    r.written_down(talk, Ok("打开记事本。"));
    assert_eq!((r.flight(), r.whys().len()), (id, 1), "it is not asked again");
    assert!(r.a.flights[&id].ahead.is_none(), "and nobody has to say whether that was enough");
    // it waited for more, but that was all
    r.reply(id, Action::Wait { on: WaitFor::User });
    r.end(id);
    assert_eq!(r.whys(), ["next step"]);
    assert!(r.flight() > id && r.log().contains("打开记事本。\nThat was said completely"));
    // this time it is the end
    let id = r.flight();
    r.reply(id, Action::Wait { on: WaitFor::User });
    r.end(id);
    assert!(r.whys().is_empty(), "nothing more to ask");
    // too little to begin with is enough once it is all there is
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "再大一点。".into()));
    r.a.on(Ev::Clear(talk, "再大一点。".len(), Ok(false)));
    assert!(r.whys().is_empty());
    r.written_down(talk, Ok("再大一点。"));
    assert_eq!(r.whys(), ["speech"]);
    r.a.on(Ev::Clear(talk, "再大一点。".len(), Ok(true)));
    assert_eq!(r.whys(), ["speech"], "too late to matter");
    assert_eq!(r.a.task.heard, "打开记事本。\n再大一点。");
    // what the answer wanted to do before the end was known is done now
    r.type_in("再来一次");
    r.end(r.flight());
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "点这个。".into()));
    let id = r.flight();
    r.reply(id, Action::Click { x: 300, y: 100 });
    r.a.on(Ev::Clear(talk, "点这个。".len(), Err("too late".into())));
    assert!(r.whys().is_empty());
    r.written_down(talk, Err("转写失败"));
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "点那个".into()));
    let id = r.flight();
    r.reply(id, Action::Click { x: 400, y: 100 });
    assert!(r.presses().is_empty());
    r.written_down(talk, Ok("点那个。"));
    assert_eq!(r.presses(), ["click(400, 100)"]);
}

#[tokio::test]
async fn asked_twice_the_quicker_answer_counts() {
    let mut r = held_in_pieces("twice");
    (r.a.cfg.provider.twice, r.a.cfg.provider.ahead) = (true, true);
    r.type_in("点这个");
    assert_eq!(r.whys(), ["speech", "speech"]);
    let ids: Vec<_> = r.a.flights.iter().filter(|(_, f)| !f.quick).map(|(id, _)| *id).collect();
    r.reply(ids[1], Action::Click { x: 100, y: 100 });
    r.reply(ids[0], Action::Click { x: 500, y: 500 });
    r.end(ids[0]);
    assert_eq!(r.presses(), ["click(100, 100)"]);
    assert_eq!(r.a.flights.len(), 1);
    r.end(ids[1]);
    r.hands_done(true);
    assert_eq!(r.whys(), ["next step", "next step"]);
    // one that has nothing to do does not end the turn as long as the other may
    let ids: Vec<_> = r.a.flights.keys().copied().collect();
    r.reply(ids[0], Action::Wait { on: WaitFor::Screen });
    r.end(ids[0]);
    assert!(r.a.task.screen_waits == 0 && r.a.look.is_none());
    r.reply(ids[1], Action::Wait { on: WaitFor::Screen });
    r.end(ids[1]);
    assert_eq!(r.a.task.screen_waits, 1, "and it is one wait, not two");
    // while the user still talks, one is enough
    r.a.task.finished = None;
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "再点那个。".into()));
    assert_eq!(r.a.flights.values().filter(|f| f.ahead.is_some()).count(), 1);
}

/// One question that thinks, and after a while the same one without thinking: (the first, the second).
fn plainly(r: &mut Rig, words: &str) -> (u64, u64) {
    r.a.cfg.provider.plain_after_ms = 60;
    r.type_in(words);
    let first = r.flight();
    r.a.on_tick();
    assert_eq!(r.whys().len(), 1, "it has only just begun");
    std::thread::sleep(Duration::from_millis(80));
    r.a.on_model(first, (1920, 1080), ModelEv::Thought("让我想想".into()));
    r.a.on_tick();
    assert_eq!(r.whys(), ["speech", "speech"], "that it can be heard thinking makes the wait no shorter");
    let second = r.flight();
    assert!(second > first && r.a.flights[&second].plain && !r.a.flights[&first].plain);
    (first, second)
}

#[tokio::test]
async fn what_is_thought_about_for_too_long_is_asked_again_without_thinking() {
    let mut r = held("plain", None);
    let (first, second) = plainly(&mut r, "点这个");
    std::thread::sleep(Duration::from_millis(80));
    r.a.on_tick();
    assert_eq!(r.whys().len(), 2, "once");
    // the name waits for the first step, then all of it counts
    r.reply(second, Action::Task { name: Some("点一点".into()), lasting: false });
    assert!(r.a.name.is_none() && r.a.flights.contains_key(&first));
    r.reply(second, Action::Click { x: 100, y: 100 });
    assert_eq!((r.presses(), r.a.name.as_deref()), (vec!["click(100, 100)".to_string()], Some("点一点")));
    assert!(!r.a.flights.contains_key(&first), "the one that thinks is given up");
    r.reply(first, Action::Click { x: 500, y: 500 });
    r.reply(second, Action::Done);
    r.end(second);
    r.hands_done(true);
    assert!(r.presses().is_empty() && r.a.task.finished.is_none(), "one click, and whether that was all is seen on the next picture");
    assert_eq!(r.whys(), ["next step"]);
    let log = r.written();
    assert!(log.contains("\"plain\"") && log.contains("\"won\"") && log.contains("{\"chars\":4}") && !log.contains("让我想想"), "{log}");
    // 0: never
    r.a.cfg.provider.plain_after_ms = 0;
    std::thread::sleep(Duration::from_millis(80));
    r.a.on_tick();
    assert_eq!(r.whys().len(), 1);
}

#[tokio::test]
async fn an_answer_without_thinking_may_only_act_and_point_out() {
    let says = |text: &str| Action::Reply { near: None, look: Look::default(), stay: Stay::Long, text: text.into(), finished: true };
    for (n, what) in [Action::Done, Action::Wait { on: WaitFor::User }, Action::LookCloser { part: None }, says("大约三十"), Action::TakeNote { text: "三十".into() }].into_iter().enumerate() {
        let mut r = held(&format!("plain-only-{n}"), None);
        let (first, second) = plainly(&mut r, "算一下");
        r.reply(second, what.clone());
        r.end(second);
        assert!(r.a.task.finished.is_none() && !r.a.task.resting && r.a.task.steps.is_empty() && r.a.closer.is_none(), "{what:?}");
        assert!(r.whys() == ["speech"] && r.a.flights.contains_key(&first) && r.written().contains("set_aside"), "{what:?}");
        std::thread::sleep(Duration::from_millis(80));
        r.a.on_tick();
        assert_eq!(r.whys(), ["speech"], "not again and again");
        // the one that thinks has the say
        r.reply(first, Action::Click { x: 500, y: 500 });
        assert_eq!(r.presses(), ["click(500, 500)"]);
    }
}

#[tokio::test]
async fn what_it_points_out_without_thinking_is_shown_at_once() {
    let mut r = held("plain-marks", None);
    let (first, second) = plainly(&mut r, "第三行在哪");
    r.answers(second, (1..4).map(|n| Action::Label { id: format!("l{n}"), x: 300, y: 100 * n, with: None, look: Look::default(), stay: Stay::Long, text: format!("第{n}行") }).collect());
    assert!(!r.a.flights.contains_key(&first) && !r.written().contains("set_aside"));
    assert_eq!(r.a.task.steps.iter().filter(|s| s.text.starts_with("label")).count(), 3);
}

/// What the window calls the first action is something the user can see.
#[tokio::test]
async fn a_note_is_not_the_first_action() {
    let mut r = held("note-first", None);
    r.type_in("点这个");
    let id = r.flight();
    r.reply(id, Action::TakeNote { text: "先记一笔".into() });
    assert_eq!(r.a.flights[&id].first, None);
    r.reply(id, Action::Click { x: 100, y: 100 });
    assert!(r.a.flights[&id].first.is_some());
}

#[tokio::test]
async fn once_the_one_that_thinks_has_come_to_something_it_has_the_say() {
    let mut r = held("plain-late", None);
    let (first, second) = plainly(&mut r, "点这个");
    r.reply(first, Action::Done);
    assert!(r.a.task.finished.is_some() && !r.a.flights.contains_key(&second));
    r.reply(second, Action::Click { x: 100, y: 100 });
    assert!(r.presses().is_empty(), "nothing is done after the end");
    // it fails: then the other one counts, whatever it says
    let mut r = held("plain-alone", None);
    let (first, second) = plainly(&mut r, "点这个");
    r.a.on_model(first, (1920, 1080), ModelEv::Failed("away".into()));
    assert_eq!(r.whys(), ["speech"]);
    r.reply(second, Action::Done);
    r.end(second);
    assert!(r.a.task.finished.is_some());
    // new words make both of them useless
    let mut r = held("plain-words", None);
    let (first, second) = plainly(&mut r, "点这个");
    let talk = r.press();
    r.written_down(talk, Ok("算了，点那个"));
    assert!(!r.a.flights.contains_key(&first) && !r.a.flights.contains_key(&second) && r.whys() == ["speech"]);
}

#[tokio::test]
async fn the_bar_is_there_from_the_last_word_until_it_is_done_and_something_in_it_moves() {
    let mut r = held("bar", None);
    r.a.cfg.model.quick = false;
    let bar = |r: &mut Rig| {
        r.a.show_bar();
        r.a.bar.as_ref().map(|b| (b.text.clone(), b.moves))
    };
    let works = Some(("执行中".to_string(), true));
    r.type_in("点这个");
    assert_eq!(bar(&mut r), works, "nothing has come of it yet");
    let id = r.flight();
    r.reply(id, Action::Click { x: 100, y: 100 });
    assert_eq!(bar(&mut r), works);
    r.done(true);
    assert_eq!(bar(&mut r), works, "between two steps");
    let id = r.flight();
    r.answers(id, vec![Action::Done]);
    assert_eq!(bar(&mut r), None);
    // the next request, long before anybody has moved
    r.type_in("再点那个");
    assert_eq!(bar(&mut r), works);
    let talk = r.press();
    assert_eq!(bar(&mut r), Some(("聆听中".into(), false)));
    r.written_down(talk, Err("没有听到说话"));
    assert_eq!(bar(&mut r), works);
    // it is the user's turn: nothing moves, or there is nothing at all
    let id = r.flight();
    r.answers(id, vec![Action::Wait { on: WaitFor::Step }]);
    assert_eq!(bar(&mut r).map(|b| b.1), Some(false));
    r.type_in("点好了");
    let id = r.flight();
    r.answers(id, vec![Action::Wait { on: WaitFor::User }]);
    assert_eq!(bar(&mut r), None);
}

#[tokio::test]
async fn a_page_that_has_loaded_is_asked_about_at_once() {
    let mut r = held("afresh", None);
    r.a.cfg.provider.twice = true;
    r.type_in("打开那个网页");
    let old: Vec<_> = r.a.flights.iter().filter(|(_, f)| !f.quick).map(|(id, _)| *id).collect();
    let rest = Duration::from_millis(r.a.cfg.screen.quiet_ms + 30);
    std::thread::sleep(rest);
    r.a.on_tick();
    assert_eq!(r.whys(), ["speech", "speech"], "nothing has changed");
    r.a.store.push(flat(1920, 1080, 90));
    r.a.on_tick();
    assert_eq!(r.whys(), ["speech", "speech"], "not as long as it moves");
    std::thread::sleep(rest);
    r.a.on_tick();
    r.a.on_tick();
    let new: Vec<_> = r.a.flights.iter().filter(|(_, f)| f.why == AFRESH).map(|(id, _)| *id).collect();
    assert_eq!((new.len(), r.whys().len()), (1, 3), "once, and not twice at the same time");
    // the old ones only see that it is loading; the new one goes on
    for id in old {
        r.reply(id, Action::Wait { on: WaitFor::Screen });
        r.end(id);
    }
    assert_eq!((r.a.task.screen_waits, r.whys()), (0, vec![AFRESH]));
    r.reply(new[0], Action::Click { x: 100, y: 100 });
    assert_eq!(r.presses(), ["click(100, 100)"]);
    // if the last step was to wait for it, what was asked before it came does not count any more
    let id = new[0];
    r.reply(id, Action::Wait { on: WaitFor::Screen });
    r.end(id);
    r.hands_done(true);
    r.hands_done(false);
    assert_eq!(r.whys(), ["next step", "next step"]);
    let old: Vec<_> = r.a.flights.keys().copied().collect();
    r.a.store.push(flat(1920, 1080, 200));
    std::thread::sleep(rest);
    r.a.on_tick();
    assert_eq!(r.whys(), ["screen", "screen"]);
    r.reply(old[0], Action::Click { x: 100, y: 100 });
    assert!(r.a.acting.is_none(), "or it would open the same thing again");
    // but that happens only once, or something that never stops changing would never get an answer
    r.a.store.push(flat(1920, 1080, 90));
    std::thread::sleep(rest);
    r.a.on_tick();
    assert_eq!(r.whys(), ["screen", "screen", AFRESH]);
    // whoever wants to spend less waits for the answer
    let mut r = held("afresh-not", None);
    r.type_in("打开那个网页");
    r.a.store.push(flat(1920, 1080, 90));
    std::thread::sleep(rest);
    r.a.on_tick();
    assert_eq!(r.whys(), ["speech"]);
}

/// One question at a time, but the whole sentence is asked about as soon as it is there.
#[tokio::test]
async fn the_whole_sentence_does_not_wait_for_the_answer_to_its_beginning() {
    let mut r = held("ahead-one", None);
    (r.a.cfg.provider.ahead, r.a.cfg.model.max_parallel) = (true, 1);
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "打开记事本。".into()));
    r.a.on(Ev::Clear(talk, "打开记事本。".len(), Ok(true)));
    r.a.on(Ev::SoFar(talk, "打开记事本。写你好。".into()));
    r.a.on(Ev::Clear(talk, "打开记事本。写你好。".len(), Ok(true)));
    let id = r.flight();
    assert_eq!(r.whys(), ["speech"], "one at a time while the user talks");
    r.written_down(talk, Ok("打开记事本。写你好。换行。"));
    assert!(r.whys() == ["speech"] && r.flight() > id && r.a.flights[&r.flight()].ahead.is_none(), "asked at once, in place of the one about the beginning");
    assert!(r.log().contains("换行。\nThat was said completely"), "{}", r.log());
}

/// Whoever is at work hears of new words at once, and nothing is broken off for them.
#[tokio::test]
async fn while_it_is_at_work_new_words_go_along() {
    let mut r = held("along", None);
    (r.a.cfg.provider.ahead, r.a.cfg.live.ask_every_ms) = (true, 1000);
    r.type_in("算一加一");
    let id = r.flight();
    let click = |x: i32| Action::Click { x, y: 100 };
    r.reply(id, click(100));
    r.reply(id, click(200));
    r.end(id);
    let before = r.a.generation.load(Ordering::Relaxed);
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "再加二。".into()));
    assert_eq!(r.a.task.heard, "算一加一\n再加二。");
    r.hands_done(true);
    assert_eq!(r.presses(), ["click(100, 100)", "click(200, 100)"], "the key is still down, and what was decided goes on");
    r.hands_done(true);
    assert_eq!((r.whys(), r.a.generation.load(Ordering::Relaxed)), (vec!["next step"], before));
    assert!(r.log().contains("再加二。\nThe user is still talking"), "{}", r.log());
    // that question knows all of it, so nobody has to ask again
    let id = r.flight();
    r.written_down(talk, Ok("再加二。"));
    assert_eq!((r.whys(), r.flight()), (vec!["next step"], id));
    // the last words are not known to whoever is at work now: the step at hand is finished, and then it is decided anew
    r.reply(id, click(300));
    r.reply(id, click(400));
    r.end(id);
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "不用加了。".into()));
    r.written_down(talk, Ok("不用加了。"));
    r.hands_done(true);
    assert_eq!((r.presses().len(), r.whys()), (1, vec!["next step"]));
    // words that turn it around do not wait for the key either
    r.reply(r.flight(), click(500));
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "不对。".into()));
    assert!(r.a.generation.load(Ordering::Relaxed) > before);
    assert!(r.a.key_is_down());
}

/// Who writes every word at once has no pauses to go by: it is asked from time to time, and when the user falls silent.
#[tokio::test]
async fn while_the_key_is_held_it_is_asked_as_with_an_open_microphone() {
    let mut r = held("held-open", None);
    (r.a.cfg.provider.ahead, r.a.cfg.live.ask_every_ms) = (false, 1000);
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "打开".into()));
    r.a.on(Ev::SoFar(talk, "打开记事本".into()));
    r.a.on_tick();
    assert!(r.whys().is_empty(), "not for every word");
    r.a.task.unseen = Some(Instant::now() - Duration::from_millis(1100));
    r.a.on_tick();
    assert_eq!(r.whys(), ["meanwhile"]);
    let id = r.flight();
    r.reply(id, Action::OpenApp { name: "记事本".into() });
    r.end(id);
    r.hands_done(true);
    let id = r.flight();
    r.reply(id, Action::Wait { on: WaitFor::User });
    r.end(id);
    assert!(r.whys().is_empty());
    // more words, and then nothing while the key stays down
    r.a.on(Ev::SoFar(talk, "打开记事本，写你好".into()));
    r.silence(800);
    r.a.on_tick();
    assert_eq!(r.whys(), ["silence"]);
    let id = r.flight();
    // all of it was known, and the question about it is on its way; the punctuation may be different in the end
    r.written_down(talk, Ok("打开记事本，写你好。"));
    assert_eq!((r.whys(), r.flight()), (vec!["silence"], id));
    assert_eq!(r.a.task.heard, "打开记事本，写你好。");
    // it only waited because more might have come
    r.reply(id, Action::Wait { on: WaitFor::User });
    r.end(id);
    assert_eq!(r.whys(), ["next step"]);
    assert!(r.log().contains("写你好。\nThat was said completely"), "{}", r.log());
}

#[tokio::test]
async fn stop_counts_before_the_key_is_let_go() {
    let mut r = held("stop-held", None);
    r.type_in("算一加一");
    r.reply(r.flight(), Action::Click { x: 100, y: 100 });
    let before = r.a.generation.load(Ordering::Relaxed);
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "停".into()));
    r.a.on_tick();
    assert_eq!(r.a.generation.load(Ordering::Relaxed), before, "it might become a longer word");
    let settle = |r: &mut Rig| {
        r.a.talks[0].stop = Some(Instant::now() - PHRASE_SETTLED);
        r.a.on_tick();
    };
    settle(&mut r);
    assert!(r.a.generation.load(Ordering::Relaxed) > before && r.a.task.heard.is_empty() && r.a.flights.is_empty());
    assert!(r.a.key_is_down(), "but the user may go on talking");
    // what follows is a new task, and does not begin with "stop"
    r.a.on(Ev::SoFar(talk, "停。打开记事本".into()));
    assert_eq!(r.a.task.heard, "打开记事本");
    r.written_down(talk, Ok("停。打开记事本。"));
    assert_eq!((r.a.task.heard.as_str(), r.whys()), ("打开记事本。", vec!["speech"]));
    // and nothing more than that is no task
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "停。".into()));
    settle(&mut r);
    r.written_down(talk, Ok("停。"));
    assert!(r.a.task.heard.is_empty() && !r.a.task.engaged && r.a.flights.is_empty());
    // "停车场" is no stop, nor is one in the middle of a sentence
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "停".into()));
    r.a.on(Ev::SoFar(talk, "停车场在哪".into()));
    assert!(r.a.talks[0].stop.is_none() && r.a.task.heard == "停车场在哪");
}

/// With the mouse in the user's hand, holding the key means that it may go on; whoever takes the mouse while talking is let have it.
#[tokio::test]
async fn talking_goes_on_after_the_mouse_was_taken() {
    let mut r = held("mouse-held", None);
    r.type_in("算一加一");
    r.reply(r.flight(), Action::Click { x: 100, y: 100 });
    r.a.on_guard(GuardEv::Takeover(Touch::Button));
    assert!(r.a.paused.is_some());
    let talk = r.press();
    r.a.on(Ev::SoFar(talk, "继续，点右边".into()));
    assert!(r.a.paused.is_none() && r.a.task.heard.ends_with("继续，点右边"));
    r.a.paused = Some((Instant::now(), 0));
    r.a.on(Ev::SoFar(talk, "继续，点右边那个".into()));
    assert!(r.a.paused.is_some() && r.a.task.heard.ends_with("点右边"), "not while the user is still talking");
    r.written_down(talk, Ok("继续，点右边那个。"));
    assert!(r.a.paused.is_none() && r.a.task.heard.ends_with("继续，点右边那个。"));
}

#[test]
fn the_rest_of_a_sentence_is_found_whatever_becomes_of_its_punctuation() {
    use super::push_to_talk::rest;
    assert_eq!(rest("打开记事本，写你好。", "打开记事本"), Some("，写你好。"));
    assert_eq!(rest("打开记事本，写你好。", "打开记事本。"), Some("写你好。"));
    assert_eq!(rest("Open Notepad and write", "open notepad"), Some(" and write"));
    assert_eq!((rest("好", "好。"), rest("好。", "")), (Some(""), Some("好。")));
    assert_eq!((rest("打开计算器", "打开记事本"), rest("打开", "打开记事本")), (None, None));
}

/// From the key to the words, with a pause in between: the first part is known before the key is let go.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pause_is_enough_to_write_down_the_beginning() {
    let (url, mut got) = service::stand_in(|n, _| (200, json!({"text": (["打开记事本。", "写你好。"][n])}).to_string())).await;
    let mut r = held("ahead-record", Some(Transcriber::new(service::to(Api::DeepSeek, &url), Key::fake("k")).unwrap()));
    r.a.cfg.provider.ahead = true;
    let file = r.dir.join("speech.wav");
    let quiet = vec![0; 12000];
    std::fs::write(&file, crate::transcriber::wav(&[service::speech(0.8), quiet, service::speech(0.8)].concat())).unwrap();
    r.a.opts.source = Source::Wav(file);
    r.a.on_guard(GuardEv::Talk(true));
    let t0 = Instant::now();
    while r.a.task.heard.is_empty() {
        assert!(t0.elapsed() < Duration::from_millis(2000), "it is known while the user talks");
        tokio::time::sleep(Duration::from_millis(10)).await;
        while let Ok(e) = r._ev.try_recv() {
            r.a.on(e);
        }
    }
    assert!(r.a.key_is_down() && r.a.task.heard == "打开记事本。");
    // silent for longer than the end of a word lasts
    tokio::time::sleep(Duration::from_millis(2550).saturating_sub(t0.elapsed())).await;
    let up = Instant::now();
    r.a.on_guard(GuardEv::Talk(false));
    while r.a.listening() {
        assert!(up.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(5)).await;
        while let Ok(e) = r._ev.try_recv() {
            r.a.on(e);
        }
    }
    assert_eq!(r.a.task.heard, "打开记事本。写你好。");
    assert_eq!(r.written().matches("\"written_down\"").count(), 2);
    let sent: usize = std::iter::from_fn(|| got.try_recv().ok()).map(|s| s.samples.len()).sum();
    assert!(sent as f64 / crate::audio::RATE as f64 > 2.0, "nothing was left out");
}

/// Stands in for DeepSeek: it keeps nothing, and turns down whatever leaves out a part of what came before, as DeepSeek does.
/// `script`: the answers to the questions with a picture; none: the connection breaks.
async fn pretend_deepseek(script: Vec<Vec<(&'static str, Value)>>) -> (String, mpsc::UnboundedReceiver<Value>) {
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let (tx, rx) = mpsc::unbounded_channel();
    let (all, looks) = (Arc::new(std::sync::Mutex::new((VecDeque::from(script), Vec::<Value>::new()))), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
    tokio::spawn(async move {
        while let Ok((mut s, _)) = server.accept().await {
            let (all, looks, tx) = (all.clone(), looks.clone(), tx.clone());
            tokio::spawn(async move {
                let mut b = vec![];
                let (head, body) = loop {
                    if s.read_buf(&mut b).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let Some(at) = b.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                    let head = String::from_utf8_lossy(&b[..at]).to_string();
                    let len = head.to_lowercase().split("content-length:").nth(1).and_then(|l| l.lines().next()?.trim().parse().ok()).unwrap_or(0);
                    if b.len() >= at + 4 + len {
                        break (head, serde_json::from_slice::<Value>(&b[at + 4..]).unwrap_or_default());
                    }
                };
                if !head.starts_with("POST /responses ") {
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}").await;
                    return;
                }
                if body["tools"][0]["name"] == "point" {
                    // a second look: found a little to the right and below of the middle, unless its words say otherwise
                    let about = body["input"].to_string();
                    let call = |name: &str, args: Value| json!({"type": "function_call", "name": name, "arguments": args.to_string()});
                    // one of three is far off, and it is the first to answer
                    let odd = looks.fetch_add(1, Ordering::Relaxed) % 3 == 0;
                    let call = if about.contains("找不到") { call("not_here", json!({})) } else { call("point", if odd { json!({"x": 100, "y": 500}) } else { json!({"x": 500, "y": 280}) }) };
                    let answer = json!({"output": [call], "usage": {"input_tokens": 700, "output_tokens": 12}}).to_string();
                    let status = if about.contains("出错") { "400 Bad Request" } else { "200 OK" };
                    let _ = tx.send(body);
                    tokio::time::sleep(Duration::from_millis(if about.contains("很慢") { 900 } else if odd { 150 } else { 250 })).await;
                    let _ = s.write_all(format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}", answer.len()).as_bytes()).await;
                    return;
                }
                // our own answers in the conversation, as they were given
                let given: Vec<Value> = body["input"].as_array().into_iter().flatten().filter(|i| matches!(i["type"].as_str(), Some("reasoning" | "function_call"))).cloned().collect();
                let answer = {
                    let mut all = all.lock().unwrap();
                    assert!(all.1.starts_with(&given), "each part of its answers comes back as it was");
                    match all.0.pop_front() {
                        Some(a) if a.is_empty() => None,
                        a => {
                            let mut events = stream(&a.unwrap_or_else(waits), 30);
                            let n = all.1.len();
                            let calls = events.iter().filter(|e| e.1["type"] == "response.function_call_arguments.done").map(|e| e.1.clone()).collect::<Vec<_>>();
                            let added = events.iter().filter(|e| e.1["type"] == "response.output_item.added").map(|e| e.1["item"].clone());
                            let mut output = vec![json!({"type": "reasoning", "id": format!("rs_{n}"), "content": [{"type": "reasoning_text", "text": "嗯"}]})];
                            output.extend(added.zip(&calls).map(|(mut item, done)| {
                                item["arguments"] = done["arguments"].clone();
                                item
                            }));
                            events.last_mut().unwrap().1["response"]["output"] = json!(output);
                            // a new conversation forgets the old one
                            all.1 = given.into_iter().chain(output).collect();
                            Some(events)
                        }
                    }
                };
                let _ = tx.send(body);
                let Some(events) = answer else { return };
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n").await;
                for (ms, e) in events {
                    tokio::time::sleep(Duration::from_millis(ms.min(30))).await;
                    if s.write_all(format!("event: x\ndata: {e}\n\n").as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (url, rx)
}

/// Every call has its result, and right after the answer it belongs to.
fn complete(q: &Value) {
    let input = q["input"].as_array().unwrap();
    for (i, c) in input.iter().enumerate().filter(|(_, c)| c["type"] == "function_call") {
        let there = input[i..].iter().filter(|o| o["type"] == "function_call_output" && o["call_id"] == c["call_id"]).count();
        assert_eq!(there, 1, "{}", c["call_id"]);
    }
}

fn deepseek(r: &mut Rig, url: String) {
    let file = r.dir.join("settings.toml");
    std::fs::write(&file, "[model]\nprovider = \"deepseek\"\nquick = false\n[provider.deepseek]\ntwice = false").unwrap();
    let cfg = Config::load(&file, None, None).unwrap();
    let provider = Provider { url: url.clone(), ..cfg.provider.clone() };
    let line = crate::conversation::Line::telling_all(provider.clone(), Auth::Key(Key::fake("test")), r.a.log.clone(), crate::vision::client().unwrap());
    let old = r.a.vision.clone();
    let case = Case { small: false, parts: true, twice: true, whole: true, ..old.case };
    r.a.vision = Arc::new(Vision { http: old.http.clone(), auth: Auth::Key(Key::fake("test")), provider: provider.clone(), quality: 85, prompts: Arc::new(crate::prompts::Prompts::of(Api::DeepSeek)), case, line: Some(line) });
    r.a.cfg = cfg;
    r.a.cfg.provider = provider;
}

/// Where a click on the picture that DeepSeek gets lands on a screen of 1920x1080.
fn there(x: i32, y: i32) -> String {
    let (x, y) = crate::frame::to_native(x, y, (1722, 966), (1920, 1080));
    format!("click({x}, {y})")
}

fn all(asked: &mut mpsc::UnboundedReceiver<Value>) -> Vec<Value> {
    std::iter::from_fn(|| asked.try_recv().ok()).inspect(|q| {
        complete(q);
        assert!(!q.to_string().contains("\"once\""), "that is for us alone");
    }).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_step_nobody_knows_is_given_back_with_the_right_way_to_write_it() {
    let mut r = held("misread", None);
    let click = |x: i32| ("click", json!({"x": x, "y": 100}));
    let (url, mut asked) = pretend_deepseek(vec![
        vec![click(100), ("tap", json!({"x": 200, "y": 100})), ("release", json!({}))],
        // this one is clear enough
        vec![("press", json!({"keys": "enter"})), click(400)],
        // nothing in these that could be done
        vec![("ctrl+click", json!({"x": 1, "y": 1}))],
        vec![("scroll", json!({"x": 1, "y": 1}))],
        vec![("done", json!({}))],
    ])
    .await;
    deepseek(&mut r, url);
    r.type_in("点一下左边");
    let did = r.until("the end", |r| r.a.task.finished.is_some()).await;
    assert_eq!(did, [there(100, 100), "hotkey(enter)".into(), there(400, 100)], "what was clear is done, what came after the unknown one is not");
    let all = all(&mut asked);
    assert_eq!(all.len(), 5);
    let told = |q: &Value| outputs(q).last().unwrap().to_string();
    let (a, b, c) = (told(&all[1]), told(&all[3]), told(&all[4]));
    assert!(a.starts_with("click -> done; tap -> not carried out: the program cannot read it: {") && a.contains("\"x\":200"), "{a}");
    assert!(a.contains("there is no such step") && a.contains(r#"{"do":"click","target":"右上角的关闭小叉","small":true,"x":700,"y":80}"#) && a.ends_with("the last 1: not carried out: it came after what could not be read"), "{a}");
    assert!(b.contains("ctrl+click") && b.contains("hold, click, release"), "{b}");
    assert!(c.contains("missing or of the wrong kind") && c.contains(r#""direction":"#) && !c.contains("double_click"), "only the way to write this one: {c}");
    r.until("its last bytes", |r| r.a.flights.is_empty()).await;
    assert!(r.written().contains("\"misread\"") && r.a.task.trouble == 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_part_of_the_screen_is_enlarged_when_it_asks_for_it() {
    let mut r = held("closer", None);
    let part = ("look_closer", json!({"x": 100, "y": 100, "to_x": 500, "to_y": 400}));
    let click = |x: i32| ("click", json!({"x": x, "y": 100}));
    let (url, mut asked) = pretend_deepseek(vec![vec![part.clone()], vec![click(100), part], vec![click(200)], vec![("done", json!({}))]]).await;
    deepseek(&mut r, url);
    r.type_in("点一下小格子");
    assert_eq!(r.until("the end", |r| r.a.task.finished.is_some()).await, [there(100, 100), there(200, 100)]);
    let all = all(&mut asked);
    // historical screen/zoom images are pruned; each turn sends only its current screen (or reuses the latest screen when unchanged) plus any new zoom
    assert_eq!(all.iter().map(pictures).collect::<Vec<_>>(), [1, 2, 2, 1]);
    let news = |q: &Value| q["input"].as_array().unwrap().last().unwrap()["content"].as_array().unwrap().iter().filter_map(|c| c["text"].as_str().map(String::from)).collect::<Vec<_>>();
    let t = news(&all[1]);
    let (at, whole) = (t.iter().position(|t| t.contains("you wanted to see")).unwrap(), t.iter().position(|t| t.starts_with("Screen now, 1722x966")).unwrap());
    assert!(at < whole && whole == t.len() - 1, "the picture to press on comes last: {t:?}");
    assert!(t[at].contains("(100, 100) to (500, 400) of the whole screen below"), "{}", t[at]);
    assert!(!news(&all[3]).iter().any(|t| t.contains("you wanted to see")), "only once");
    assert_eq!(outputs(&all[1]).last().unwrap(), &"done, that part comes enlarged with the next screenshot");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn small_things_are_looked_at_twice_and_nothing_overtakes_them() {
    let mut r = held("twice", None);
    let click = |what: &str, small: bool, x: i32| ("click", json!({"target": what, "small": small, "x": x, "y": 300}));
    let (url, mut asked) = pretend_deepseek(vec![
        vec![click("保存图标", true, 400), ("type_text", json!({"text": "你好"})), click("大按钮", false, 700), click("找不到的小叉", true, 900)],
        vec![click("出错的箭头", true, 1000)],
        vec![("done", json!({}))],
    ])
    .await;
    deepseek(&mut r, url);
    r.type_in("存一下");
    let did = r.until("the end", |r| r.a.task.finished.is_some()).await;
    // 960x540 pixels show 480x270 of the screen: 20 to the right and 10 down of the middle are 10 and 5 there
    let whole = Whole { screen: (1920, 1080), sent: (1722, 966), scale: 1.0 };
    let (x, y) = whole.on_whole(&whole.near((400, 300)), (500.0, 280.0));
    assert_eq!((x - 400, y - 300), (9, 4));
    let first = [there(x, y), "type_text(\"你好\")".into(), there(700, 300), there(900, 300), there(1000, 300)];
    assert_eq!(did, first, "in the order in which it wrote them; where the second look fails, the place stays");
    let all: Vec<Value> = std::iter::from_fn(|| asked.try_recv().ok()).collect();
    let (looks, asks): (Vec<_>, Vec<_>) = all.iter().partition(|q| q["tools"][0]["name"] == "point");
    assert_eq!((looks.len(), asks.len()), (9, 3), "only for what it calls small; probe once then fan out remaining votes on mismatch/not_here/error");
    assert!(looks[0]["input"].to_string().contains("要点的是：保存图标") && pictures(looks[0]) == 1 && looks[0]["reasoning"]["effort"] == "none");
    let log = r.written();
    assert!(log.contains("\"second_looks\":[") && log.contains("\"agreed\":true") && log.contains("HTTP 400"), "{log}");
    assert!(log.contains("\"small\":true") && log.contains("\"small\":false"));
    // told in words, it still says what was pressed
    assert!(r.log().contains(" on \"保存图标\" -> done"), "{}", r.log());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn keys_close_together_are_looked_at_twice_whatever_it_says() {
    let mut r = held("keypad", None);
    let key = |what: &str, x: i32, y: i32| ("click", json!({"target": what, "small": false, "x": x, "y": y}));
    let (url, mut asked) = pretend_deepseek(vec![vec![key("数字 1", 300, 420), key("很慢的数字 8", 400, 300), key("搜索框", 900, 100)], vec![("done", json!({}))]]).await;
    deepseek(&mut r, url);
    r.type_in("按 18");
    let did = r.until("the end", |r| r.a.task.finished.is_some()).await;
    let whole = Whole { screen: (1920, 1080), sent: (1722, 966), scale: 1.0 };
    let (x, y) = whole.on_whole(&whole.near((400, 300)), (500.0, 280.0));
    assert_eq!(did, [there(300, 420), there(x, y), there(900, 100)]);
    let (looks, asks): (Vec<_>, Vec<_>) = std::iter::from_fn(|| asked.try_recv().ok()).partition(|q| q["tools"][0]["name"] == "point");
    assert_eq!(looks.len(), 3, "the first one and what is far away need no second look");
    assert!(asks.len() == 2 && !r.written().contains("\"ignored\""), "it waits for the second look instead of asking again: {}", asks.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_place_it_pressed_is_shown_if_nothing_changed() {
    let mut r = held("place", None);
    let click = |x: i32| ("click", json!({"x": x, "y": 100}));
    let (url, mut asked) = pretend_deepseek(vec![vec![click(100)], vec![click(200)], vec![("done", json!({}))]]).await;
    deepseek(&mut r, url);
    r.type_in("点一下小格子");
    r.until_with("the end", |r| r.a.task.finished.is_some(), |step| step != there(100, 100)).await;
    let seen = all(&mut asked);
    assert_eq!(seen.iter().map(pictures).collect::<Vec<_>>(), [1, 2, 1], "old images and ONCE crops are not sent again");
    let said = texts(&seen[1]);
    assert!(said.contains("the very point you pressed, (100, 100)"), "{said}");
    assert!(!["missed", "did not hit", "press again", "nothing happened"].iter().any(|w| said.contains(w)), "whether it worked is not for us to say");
    assert!(!texts(&seen[2]).contains("the very point"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn both_halves_go_along_if_wanted() {
    let mut r = held("halves", None);
    r.a.store.push(flat(2560, 1440, 90));
    let (url, mut asked) = pretend_deepseek(vec![vec![("click", json!({"x": 100, "y": 100}))], vec![("done", json!({}))]]).await;
    deepseek(&mut r, url);
    assert!(!r.a.cfg.provider.halves);
    r.a.cfg.provider.halves = true;
    r.type_in("点一下小格子");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    let seen = all(&mut asked);
    assert_eq!(seen.iter().map(pictures).collect::<Vec<_>>(), [3, 3], "the old ones are not sent again");
    assert!(texts(&seen[0]).contains("The left part of the same screen") && texts(&seen[0]).contains("The right part"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_api_that_remembers_nothing_is_told_everything() {
    let mut r = held("deepseek", None);
    let click = |x: i32| ("click", json!({"x": x, "y": 100}));
    let (url, mut asked) = pretend_deepseek(vec![vec![click(100), click(200)], vec![click(300)], vec![], vec![click(400)], vec![("done", json!({}))]]).await;
    deepseek(&mut r, url);
    r.type_in("点一下左边");
    let did = r.until("the end", |r| r.a.task.finished.is_some()).await;
    assert_eq!(did, [100, 200, 300, 400].map(|x| there(x, 100)));
    let mut all = vec![];
    while let Ok(q) = asked.try_recv() {
        all.push(q);
    }
    let [first, second, broken, again, last] = all.as_slice() else { panic!("{} questions", all.len()) };
    assert_eq!((&first["model"], &first["reasoning"], &first["tool_choice"]), (&json!("deepseek-flash"), &json!({"effort": "none"}), &json!("required")));
    assert!(["store", "service_tier", "previous_response_id", "parallel_tool_calls"].iter().all(|k| first.get(k).is_none()), "only what it knows");
    assert!(!first.to_string().contains("configuration_update"));
    assert!(texts(first).contains("点一下左边\nThat was said completely"));
    assert!(first["instructions"].as_str().unwrap().contains("用户按住一个键才开麦"), "the words for whole sentences");
    // the second question: the first one (with its old screenshot pruned), all of the answer, what became of it, and the news
    let (a, b) = (first["input"].as_array().unwrap(), second["input"].as_array().unwrap());
    assert_eq!(b[0]["role"], a[0]["role"]);
    assert!(b[0].to_string().contains("[previous image omitted]") && !b[0].to_string().contains("base64,"));
    let kinds = |v: &[Value]| v.iter().map(|i| i["type"].as_str().or(i["role"].as_str()).unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(kinds(&b[a.len()..])[..3], ["reasoning", "function_call", "function_call_output"], "{:?}", kinds(b));
    assert_eq!((pictures(first), pictures(second)), (1, 1));
    all.iter().for_each(complete);
    // the connection broke: it is told anew in words, with what was done
    assert_eq!(pictures(broken), 1);
    assert_eq!(pictures(again), 1);
    assert!(texts(again).contains("click(300, 100) -> done"), "{}", texts(again));
    assert_eq!(pictures(last), 1);
    let log = r.written();
    assert!(log.contains("\"anew\"") && r.a.ledger.model() > 0.0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_long_conversation_is_shortened() {
    let mut r = held("shorten", None);
    let (url, mut asked) = pretend_deepseek((0..5).map(|i| vec![("click", json!({"x": 100 + i, "y": 100}))]).chain([vec![("done", json!({}))]]).collect()).await;
    deepseek(&mut r, url);
    r.a.cfg.provider.keep_tokens = 5000;
    r.type_in("点五下");
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    let mut seen = vec![];
    while let Ok(q) = asked.try_recv() {
        // what it is told in words instead has the places as they are on its picture, not those on the desktop
        let n = seen.len() as i32 - 1;
        assert!(n < 0 || !texts(&q).contains("Steps so far") || texts(&q).contains(&format!("click({}, 100) -> done", 100 + n)), "{}", texts(&q));
        seen.push(pictures(&q));
    }
    assert!(seen.len() == 6 && seen.iter().all(|n| *n <= 2), "old pictures go: {seen:?}");
}

/// Before the old pictures go it is told so, with a question that is asked anyway and only once in a conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn it_is_told_once_that_old_pictures_are_about_to_go() {
    let mut r = held("clearing", None);
    let (url, mut asked) = pretend_deepseek((0..4).map(|i| vec![("click", json!({"x": 100 + i, "y": 100}))]).chain([vec![("done", json!({}))]]).collect()).await;
    deepseek(&mut r, url);
    r.type_in("点四下");
    let id = r.flight();
    let news = |q: &Value| q["input"].as_array().unwrap().last().unwrap()["content"].to_string().contains("旧截图快要清掉了");
    // the first answer is as long as the conversation may nearly become
    let first = asked.recv().await.unwrap();
    assert!(!news(&first) && r.a.flights.contains_key(&id));
    r.until("the first click", |r| r.a.head.is_some()).await;
    r.a.cfg.provider.keep_tokens = r.a.head.as_ref().unwrap().tokens + 1;
    r.until("the end", |r| r.a.task.finished.is_some()).await;
    let told: Vec<bool> = all(&mut asked).iter().map(news).collect();
    assert!(told.iter().any(|t| *t) && told.windows(2).all(|t| !(t[0] && t[1])), "{told:?}");
    assert_eq!(crate::prompts::Prompts::of(Api::OpenAi).note("clearing", &[]), "", "nothing changes for the others");
}

/// Whoever chooses DeepSeek needs neither a key nor an address of OpenAI.
#[test]
fn deepseek_alone_is_enough() {
    let dir = std::env::temp_dir().join(format!("sayhand-alone-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("s.toml"), include_str!("../defaults/settings.toml")).unwrap();
    let c = Config::load(&dir.join("s.toml"), Some("deepseek"), None).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let Transcribe { url, key_env, api, .. } = c.transcriber().unwrap();
    assert!(c.duplex().is_none() && api == Api::DeepSeek);
    assert_eq!((c.provider.key_env.as_str(), key_env.as_str()), ("DEEPSEEK_API_KEY", "DEEPSEEK_API_KEY"));
    assert!([&c.provider.url, &url].iter().all(|u| u.starts_with("https://api.deepseek.com")));
}

/// Whoever holds a key while speaking means us every time, so it makes no difference whether a task is going on.
#[tokio::test]
async fn with_a_key_nothing_changes_when_tasks_decide_who_listens() {
    let run = |name: &str, on: bool| {
        let mut r = held(name, None);
        r.a.cfg.live.open_task = on;
        let mut seen = vec![];
        r.type_in("我念稿子，你跟着画");
        let id = r.flight();
        r.answers(id, vec![Action::Task { name: Some("配合讲解".into()), lasting: false }, say_so("好", false), Action::Wait { on: WaitFor::User }]);
        seen.push(format!("{:?} {:?}", r.whys(), r.tag()));
        assert_eq!(r.follow_until_asked(), Some("review"));
        let id = r.flight();
        r.answers(id, vec![Action::Done]);
        seen.push(format!("{} {:?}", r.a.task.finished.is_some(), r.tag()));
        r.type_in("大模型一次只写一个字");
        seen.push(format!("{:?} {} {:?}", r.whys(), r.a.task.finished.is_some(), r.tag()));
        let id = r.flight();
        r.answers(id, vec![Action::Wait { on: WaitFor::User }]);
        r.silence(9000);
        later_on(&mut r, 60_000);
        seen.push(format!("{:?} {:?}", r.whys(), r.tag()));
        assert!(!r.a.open());
        r.type_in("好了");
        seen.push(format!("{:?} {}", r.whys(), r.a.task.steps.len()));
        seen
    };
    assert_eq!(run("key-off", false), run("key-on", true));
}
