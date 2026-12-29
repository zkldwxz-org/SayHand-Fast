//! Everything the models are told, and the files it comes from. All of it can be edited: the files are read at startup, missing ones are
//! written again, and an unreadable one is reported with its line.
use crate::config::Api;
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const SETTINGS: &str = "settings.toml";
/// What every setting does, in both languages, for the user's own AI. Written anew with every version: there is nothing in them to change.
pub const GUIDES: [Text; 2] = [("设置说明.md", include_str!("../defaults/设置说明.md")), ("SETTINGS.md", include_str!("../defaults/SETTINGS.md"))];
const PROMPTS: &str = "prompts";
const ORIGINALS: &str = "defaults";

/// The folder with what the model that listens is told. Every provider has one of its own name.
pub const LIVE: &str = "live";

type Text = (&'static str, &'static str);

macro_rules! originals {
    ($folder:literal: $($name:literal),*) => { [$(($name, include_str!(concat!("../defaults/prompts/", $folder, "/", $name)))),*] };
}

const FOR_OPENAI: [Text; 4] = originals!["openai": "system.md", "quick.md", "tools.toml", "notes.toml"];
const FOR_DEEPSEEK: [Text; 4] = originals!["deepseek": "system.md", "quick.md", "tools.toml", "notes.toml"];
const FOR_LIVE: [Text; 3] = originals!["live": "watch.md", "listen.md", "questions.toml"];
const SETTINGS_TEXT: &str = include_str!("../defaults/settings.toml");

/// Parts of the prompts that are sent only in certain cases, by the names they have in the files.
const SMALL: &str = "small_image";
const TWICE: &str = "second_look";
const AHEAD: &str = "ahead";
const FILM: &str = "film";
const ASK_FIRST: &str = "ask_first";
const NOT_ADMIN: &str = "not_admin";
const MARKS_NOW: &str = "has_marks";
const MARKS_PAST: &str = "had_marks";
const STREAMED: &str = "streaming";
const WHOLE: &str = "push_to_talk";
const OPEN_TASK: &str = "open_task";
const NO_OPEN_TASK: &str = "no_open_task";
const MEMORY: &str = "memory";
const CHINESE: &str = "chinese";
const ENGLISH: &str = "english";

/// What a provider of this make is delivered with.
fn texts_for(api: Api) -> &'static [Text] {
    if api == Api::OpenAi { &FOR_OPENAI } else { &FOR_DEEPSEEK }
}

/// One of ours, as it was delivered.
fn original(all: &[Text], name: &str) -> &'static str {
    all.iter().find(|t| t.0 == name).expect("one of ours").1
}

/// What this run is like. Some things are told and offered only in certain cases.
#[derive(Clone, Copy, Debug, Default)]
pub struct Case {
    /// More than one display: the model may switch between them.
    pub screens: bool,
    /// The screenshots are small as a rule.
    pub small: bool,
    /// The model can have a part of the screen enlarged.
    pub parts: bool,
    /// Before it presses something small, it gets a second look at the place, enlarged.
    pub twice: bool,
    /// The user wants to be asked before what cannot be undone.
    pub ask_first: bool,
    /// This program runs as administrator.
    pub elevated: bool,
    /// The microphone is only open while the user holds a key, or they type: all of it is meant for us, and it is known when it ends.
    pub whole: bool,
    /// Somebody writes down what they say while they hold it, so the beginning of a sentence comes before its end.
    pub ahead: bool,
    /// The model can see how a place looked during the last seconds.
    pub film: bool,
    /// While a task is going on, the model hears everything that is said.
    pub open_task: bool,
    /// The user's preferences are kept.
    pub memory: bool,
    /// What was done is kept for some days, and can be looked up.
    pub records: bool,
    /// The user reads English and not Chinese.
    pub english: bool,
}

/// Texts by name, from one TOML file.
#[derive(Clone, Debug, PartialEq)]
struct Named(BTreeMap<String, String>);

#[derive(Clone, Debug, PartialEq)]
pub struct Prompts {
    main: String,
    quick: String,
    watch: String,
    listen: String,
    tools: Named,
    notes: Named,
    questions: Named,
}

/// Without the lines that are only for the reader, and without the gaps they leave.
fn plain(text: &str) -> String {
    let mut out = String::new();
    for l in text.trim_start_matches('\u{feff}').lines().map(str::trim_end).filter(|l| !l.trim_start().starts_with("//")) {
        if !l.is_empty() || !(out.is_empty() || out.ends_with("\n\n")) {
            out += l;
            out.push('\n');
        }
    }
    out.trim_end().into()
}

/// "{{name}}" or "{{/name}}" on a line of its own: the name, and whether it is the end.
fn marker(line: &str) -> Option<(&str, bool)> {
    let name = line.trim().strip_prefix("{{")?.strip_suffix("}}")?.trim();
    Some(name.strip_prefix('/').map_or((name, false), |n| (n.trim(), true)))
}

/// Each part has to be one the program knows, and has to end.
fn check_parts(file: &str, text: &str, known: &[&str]) -> Result<()> {
    let mut open: Option<(&str, usize)> = None;
    for (n, l) in text.lines().enumerate().map(|(i, l)| (i + 1, l)).filter(|(_, l)| !l.trim_start().starts_with("//")) {
        match (marker(l), open) {
            (None, _) => {}
            (Some((name, _)), _) if !known.contains(&name) => bail!("{file}:{n}：未知标记 {{{{{name}}}}}，可用：{}", known.join("、")),
            (Some((name, false)), None) => open = Some((name, n)),
            (Some((name, false)), Some((o, at))) => bail!("{file}:{n}：{{{{{name}}}}} 之前缺少 {{{{/{o}}}}}（第 {at} 行开始）"),
            (Some((name, true)), Some((o, _))) if o == name => open = None,
            (Some((name, true)), _) => bail!("{file}:{n}：{{{{/{name}}}}} 没有对应的 {{{{{name}}}}}"),
        }
    }
    match open {
        Some((name, at)) => bail!("{file}:{at}：{{{{{name}}}}} 缺少 {{{{/{name}}}}}"),
        None => Ok(()),
    }
}

/// The text with those of its parts that apply.
fn pick(text: &str, applies: &[(&str, bool)]) -> String {
    let (mut out, mut hidden) = (String::new(), false);
    for l in text.lines() {
        match marker(l) {
            Some((_, true)) => hidden = false,
            Some((name, false)) => hidden = !applies.iter().any(|(n, on)| *n == name && *on),
            None if !hidden && !(l.is_empty() && out.ends_with("\n\n")) => {
                out += l;
                out.push('\n');
            }
            None => {}
        }
    }
    out.trim_end().into()
}

impl Named {
    /// `original`: names every line there can be, and counts for those that are missing.
    fn read(file: &str, text: &str, original: &str) -> Result<Self> {
        let all: BTreeMap<String, String> = toml::from_str(text).with_context(|| file.to_string())?;
        let mut out: BTreeMap<String, String> = toml::from_str(original).expect("the original is right");
        for (k, v) in all {
            let Some(old) = out.get_mut(&k) else { bail!("{file}：未知键 {k}，可用：{}", out.keys().cloned().collect::<Vec<_>>().join("、")) };
            *old = v;
        }
        Ok(Self(out))
    }

    fn get(&self, name: &str) -> &str {
        self.0.get(name).map_or("", |s| s.as_str())
    }
}

impl Default for Prompts {
    fn default() -> Self {
        Self::of(Api::OpenAi)
    }
}

impl Prompts {
    /// As delivered for providers of this make.
    pub fn of(api: Api) -> Self {
        Self::read(api.name(), api, |_, _| Ok(None)).expect("the originals are right")
    }

    /// `text`: what the user has in a file of a folder, if there is one.
    fn read(provider: &str, api: Api, text: impl Fn(&str, &str) -> Result<Option<String>>) -> Result<Self> {
        let get = |folder: &str, all: &[Text], name: &str| anyhow::Ok(text(folder, name)?.unwrap_or_else(|| original(all, name).into()));
        let prompt = |folder: &str, all: &[Text], name: &str, parts: &[&str]| -> Result<String> {
            let (t, file) = (get(folder, all, name)?, format!("{folder}/{name}"));
            check_parts(&file, &t, parts)?;
            let t = plain(&t);
            if t.is_empty() { bail!("{file} 没有内容（// 开头的行是注释）") }
            Ok(t)
        };
        let named = |folder: &str, all: &[Text], name: &str| Named::read(&format!("{folder}/{name}"), &get(folder, all, name)?, original(all, name));
        let own = texts_for(api);
        Ok(Self {
            main: prompt(provider, own, "system.md", &[SMALL, TWICE, ASK_FIRST, NOT_ADMIN, STREAMED, WHOLE, AHEAD, FILM, OPEN_TASK, NO_OPEN_TASK, MEMORY, CHINESE, ENGLISH])?,
            quick: prompt(provider, own, "quick.md", &[MARKS_NOW, MARKS_PAST, STREAMED, WHOLE])?,
            watch: prompt(LIVE, &FOR_LIVE, "watch.md", &[])?,
            listen: prompt(LIVE, &FOR_LIVE, "listen.md", &[])?,
            tools: named(provider, own, "tools.toml")?,
            notes: named(provider, own, "notes.toml")?,
            questions: named(LIVE, &FOR_LIVE, "questions.toml")?,
        })
    }

    pub fn main(&self, c: Case) -> String {
        let open = c.open_task && !c.whole;
        pick(&self.main, &[(SMALL, c.small), (TWICE, c.twice), (ASK_FIRST, c.ask_first), (NOT_ADMIN, !c.elevated), (STREAMED, !c.whole), (WHOLE, c.whole), (AHEAD, c.whole && c.ahead), (FILM, c.film), (OPEN_TASK, open), (NO_OPEN_TASK, !open), (MEMORY, c.memory), (CHINESE, !c.english), (ENGLISH, c.english)])
    }

    /// `marks`: something of ours is on the screen. `past`: something was.
    pub fn quick(&self, marks: bool, past: bool, whole: bool) -> String {
        pick(&self.quick, &[(MARKS_NOW, marks), (MARKS_PAST, past), (STREAMED, !whole), (WHOLE, whole)])
    }

    /// For Live. `sees`: it gets the screen as well.
    pub fn live(&self, sees: bool) -> &str {
        if sees { &self.watch } else { &self.listen }
    }

    /// What Live is asked about what it has just heard.
    pub fn question(&self, name: &str) -> &str {
        self.questions.get(name)
    }

    /// What the model reads about one of its functions, or about a field of one.
    pub fn tool(&self, name: &str) -> &str {
        self.tools.get(name)
    }

    /// Words for a certain situation. `values`: what to put in for the names in braces.
    pub fn note(&self, name: &str, values: &[(&str, u64)]) -> String {
        values.iter().fold(self.notes.get(name).to_string(), |s, (k, v)| s.replace(&format!("{{{k}}}"), &v.to_string()))
    }
}

/// The folder with the user's files.
pub struct Home(pub PathBuf);

impl Home {
    /// The one the program lies in.
    pub fn of_the_program() -> Result<Self> {
        let exe = std::env::current_exe().context("无法确定程序所在目录")?;
        Ok(Self(exe.parent().context("无法确定程序所在目录")?.into()))
    }

    pub fn settings(&self) -> PathBuf {
        self.0.join(SETTINGS)
    }

    /// Write files that are missing, and the unedited defaults beside them. After an update, files the user never edited become the new ones, and so
    /// do the lines of the settings that were never changed. Returns what was done, for the user.
    pub fn prepare(&self) -> Result<Vec<String>> {
        let mut back = self.put(SETTINGS, SETTINGS_TEXT)?;
        for (folder, all) in [(Api::OpenAi.name(), &FOR_OPENAI[..]), (Api::DeepSeek.name(), &FOR_DEEPSEEK), (LIVE, &FOR_LIVE)] {
            back.extend(self.put_all(folder, all)?);
        }
        for (name, text) in GUIDES {
            let (at, text) = (self.0.join(name), text.replace("\r\n", "\n"));
            if read_text(&at).ok().as_ref() != Some(&text) {
                write_text(&at, &text)?;
            }
        }
        Ok(back)
    }

    /// A provider the user has named gets a folder of its own.
    pub fn prepare_for(&self, provider: &str, api: Api) -> Result<Vec<String>> {
        self.put_all(provider, texts_for(api))
    }

    fn put_all(&self, folder: &str, all: &[Text]) -> Result<Vec<String>> {
        let each: Result<Vec<_>> = all.iter().map(|(name, text)| self.put(&format!("{PROMPTS}/{folder}/{name}"), text)).collect();
        Ok(each?.concat())
    }

    fn put(&self, name: &str, text: &str) -> Result<Vec<String>> {
        let (own, original) = (self.0.join(name), self.0.join(ORIGINALS).join(name));
        let text = text.replace("\r\n", "\n");
        // what the last version that ran here was delivered with
        let before = original.exists().then(|| read_text(&original)).transpose()?;
        if !own.exists() {
            write_text(&own, &text)?;
            write_text(&original, &text)?;
            return Ok(vec![format!("已创建 {name}")]);
        }
        let mut done = vec![];
        if let Some(before) = before.filter(|b| *b != text) {
            let mine = read_text(&own)?;
            let mut new = if mine == before { text.clone() } else if name == SETTINGS { crate::config::renew(&mine, &before, &text) } else { mine.clone() };
            if name == SETTINGS {
                new = crate::config::as_they_talk(&mine, &before, new).map_err(anyhow::Error::msg)?;
            }
            if new != mine && mine != before {
                let aside = self.aside()?;
                std::fs::copy(&own, aside.join(name)).with_context(|| format!("无法写入 {}", aside.display()))?;
                done.push(format!("已更新 {name}，改过的设置保留，原文件在 {}", aside.display()));
            } else if new != mine {
                done.push(format!("已更新 {name}"));
            } else if mine != text {
                done.push(format!("{name} 有改动，未更新，新版在 {ORIGINALS}/{name}"));
            }
            if new != mine {
                write_text(&own, &new)?;
            }
        }
        write_text(&original, &text)?;
        Ok(done)
    }

    /// A new folder for files that make room for others.
    fn aside(&self) -> Result<PathBuf> {
        let name = format!("backup-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"));
        // never one that is there already: what it holds would be lost
        let mut all = std::iter::once(name.clone()).chain((2..).map(|n| format!("{name}-{n}"))).map(|n| self.0.join(n));
        let aside = all.find(|p| !p.exists()).expect("there is always another number");
        std::fs::create_dir_all(&aside)?;
        Ok(aside)
    }

    /// Move the edited files to a backup folder and write the defaults again. Returns that folder.
    pub fn restore(&self) -> Result<PathBuf> {
        let aside = self.aside()?;
        for name in [SETTINGS, PROMPTS] {
            let own = self.0.join(name);
            if own.exists() {
                std::fs::rename(&own, aside.join(name)).with_context(|| format!("无法移动 {}", own.display()))?;
            }
        }
        self.prepare()?;
        Ok(aside)
    }

    /// What this provider is told. Files that are missing are taken as they were delivered.
    pub fn prompts(&self, provider: &str, api: Api) -> Result<Prompts> {
        let dir = self.0.join(PROMPTS);
        let r = Prompts::read(provider, api, |folder, name| {
            let path = dir.join(folder).join(name);
            path.exists().then(|| read_text(&path)).transpose()
        });
        r.with_context(|| dir.display().to_string())
    }
}

/// A text file as an editor on Windows may have saved it.
pub fn read_text(path: &Path) -> Result<String> {
    let bytes = std::fs::read(path).with_context(|| format!("无法读取 {}", path.display()))?;
    let text = String::from_utf8(bytes).ok().with_context(|| format!("{} 不是 UTF-8 编码", path.display()))?;
    Ok(text.trim_start_matches('\u{feff}').replace("\r\n", "\n"))
}

pub fn write_text(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    // the mark at the start tells every editor how the letters are written
    std::fs::write(path, format!("\u{feff}{}", text.replace('\n', "\r\n"))).with_context(|| format!("无法写入 {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Case = Case { screens: true, small: true, parts: false, twice: false, ask_first: true, elevated: false, whole: false, ahead: false, film: false, open_task: false, memory: true, records: true, english: false };

    fn folder(name: &str) -> Home {
        let dir = std::env::temp_dir().join(format!("sayhand-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Home(dir)
    }

    #[test]
    fn parts_are_sent_only_when_they_apply() {
        let p = Prompts::default();
        let none = p.main(Case { elevated: true, ..Case::default() });
        let all = p.main(ALL);
        assert!(!none.contains("ask_confirm") && !none.contains("look_closer") && !none.contains("管理员"));
        assert!(all.contains("ask_confirm") && all.contains("look_closer") && all.contains("管理员"));
        for t in [&none, &all, &p.quick(true, false, false), &p.quick(true, false, true), &p.live(true).to_string(), &p.live(false).to_string()] {
            assert!(!t.contains("{{") && !t.contains("//") && !t.contains("\n\n\n"), "{t}");
        }
        assert!(!p.quick(false, false, false).contains("erase") && p.quick(true, false, false).contains("erase"));
        assert!(!p.quick(true, false, true).contains("show_again") && p.quick(false, true, true).contains("show_again"));
        assert_eq!(p.note("waiting", &[("seconds", 12)]), "你已经等屏幕 12 秒了。");
        assert!(p.question("live_actionable").contains("clearly asked"));
    }

    /// Nobody who holds a key is told about what other people in the room may say, and the other way round.
    #[test]
    fn what_is_said_about_listening_fits_the_mode() {
        for api in [Api::OpenAi, Api::DeepSeek] {
            let p = Prompts::of(api);
            let (streamed, whole) = (p.main(ALL), p.main(Case { whole: true, ..ALL }));
            for t in [&streamed, &p.quick(true, true, false)] {
                assert!(t.contains("实时听写") && t.contains("不用等") && !t.contains("说完了"), "{t}");
            }
            for t in [&whole, &p.quick(true, true, true)] {
                assert!(!["实时听写", "0.6 秒", "另一位助手"].iter().any(|w| t.contains(w)), "{t}");
            }
            assert!(whole.contains("按住一个键") && !streamed.contains("按住一个键"));
            let ahead = p.main(Case { whole: true, ahead: true, ..ALL });
            assert!(ahead.contains("退") && ahead.len() > whole.len(), "and that the beginning of a sentence may be enough");
        }
    }

    /// Who is told that everything is heard while a task is going on: only those for whom it is so.
    #[test]
    fn what_a_task_means_is_said_only_if_it_counts() {
        for api in [Api::OpenAi, Api::DeepSeek] {
            let p = Prompts::of(api);
            let on = Case { open_task: true, ..ALL };
            assert!(p.main(on).contains("# 一件事还没完的时候") && !p.main(ALL).contains("没有人替你筛过"));
            // what was put off is over, or everybody in the room would still be heard
            assert!(p.main(ALL).contains("没有别的要做就 wait for=user") && !p.main(on).contains("没有别的要做就 wait for=user") && p.main(on).contains("没有别的要做就 done"));
            assert_eq!(p.main(Case { whole: true, ..on }), p.main(Case { whole: true, ..ALL }));
            assert!(p.note("still_open", &[("seconds", 70)]).contains(" 70 秒") && !p.note("mouse_taken", &[]).is_empty() && p.note("hands_off", &[("seconds", 3)]).contains(" 3 秒"));
        }
    }

    /// It writes in the language of the settings, and only that one is named.
    #[test]
    fn it_writes_in_the_language_the_user_reads() {
        for api in [Api::OpenAi, Api::DeepSeek] {
            let p = Prompts::of(api);
            let (zh, en) = (p.main(ALL), p.main(Case { english: true, ..ALL }));
            assert!(zh.contains("用中文") && !zh.contains("用英文") && en.contains("用英文") && !en.contains("用中文"));
            assert!([&zh, &en].iter().all(|t| t.contains("明确要") && !t.contains("用户说什么语言")));
            assert!(!p.tool("ask_confirm").contains("语言"));
        }
    }

    /// Nobody is told to remember anything where nothing is kept.
    #[test]
    fn preferences_are_mentioned_where_there_are_any() {
        for api in [Api::OpenAi, Api::DeepSeek] {
            let p = Prompts::of(api);
            assert!(p.main(ALL).contains("remember") && !p.main(Case { memory: false, ..ALL }).contains("remember"));
            let n = p.note("remember", &[]);
            assert!(n.contains("add") && n.contains("remove") && n.contains("密码"), "{n}");
        }
    }

    /// DeepSeek writes names that do not exist now and then, so it gets to see how each step is written. What it copies has to be right.
    #[test]
    fn every_example_can_be_carried_out() {
        use crate::action::{Action, WaitFor, fields, steps};
        let p = Prompts::of(Api::DeepSeek);
        let t = p.main(Case { parts: true, twice: true, whole: true, ahead: true, film: true, ..ALL });
        let (mut kinds, mut all) = (std::collections::BTreeSet::new(), 0);
        for (i, _) in t.match_indices("{\"do\":") {
            // the first complete object from here on
            let list = format!("[{}", &t[i..]);
            let (one, whole) = steps(&list)[0];
            let f = fields(one).closed;
            let name = f["do"].as_str().unwrap().to_string();
            assert!(whole && Action::from_fields(&name, &f).is_some(), "{one}");
            kinds.insert(name);
            all += 1;
        }
        kinds.extend(["double_click", "right_click", "move"].into_iter().filter(|n| t.contains(n)).map(String::from));
        assert_eq!((kinds.len(), all > 20), (16, true), "{kinds:?}");
        // what is not named there is as good as forbidden
        let named = format!("{}{}", p.tool("act"), p.tool("act_film"));
        assert!(kinds.iter().all(|k| named.contains(k.as_str())));
        assert!(!p.main(Case { film: false, ..ALL }).contains("\"watch\""));
        assert!(t.contains("look_closer") && Action::from_fields("wait", &fields(r#"{"do":"wait"}"#).closed) == Some(Action::Wait { on: WaitFor::Screen }));
        let other = Prompts::default().main(ALL);
        assert!(!other.contains("红圈") && !other.contains("\"do\""), "the other provider keeps its own words");
    }

    /// Wording that was removed on purpose and must not creep back in.
    #[test]
    fn the_prompt_describes_and_does_not_forbid() {
        for (t, most) in [(Prompts::default().main(ALL), 3900), (Prompts::of(Api::DeepSeek).main(Case { whole: true, twice: true, ..ALL }), 5500)] {
            for gone in ["绝不", "一律", "千万", "禁止", "dxdiag", "最多两次", "不要打开"] {
                assert!(!t.contains(gone), "{gone}");
            }
            assert!(t.chars().count() < most, "{}", t.chars().count());
        }
    }

    #[test]
    fn files_are_put_there_and_what_the_user_wrote_is_kept() {
        let h = folder("home");
        assert_eq!(h.prepare().unwrap().len(), 12);
        let read = |b: &str| h.prompts(b, Api::named(b).unwrap()).unwrap();
        assert_eq!((read("openai"), read("deepseek")), (Prompts::default(), Prompts::of(Api::DeepSeek)), "as they are delivered, line ends and all");
        let main = h.0.join(PROMPTS).join("deepseek").join("system.md");
        std::fs::write(&main, "// 说明\n你是小助手。\r\n{{small_image}}\n看不清就放大。\n{{/small_image}}\n").unwrap();
        assert!(h.prepare().unwrap().is_empty());
        let p = read("deepseek");
        assert_eq!((p.main(Case::default()), p.main(ALL)), ("你是小助手。".into(), "你是小助手。\n看不清就放大。".into()));
        assert_eq!(read("openai"), Prompts::default(), "each provider has its own");
        assert!(std::fs::read_to_string(h.0.join("defaults").join(PROMPTS).join("deepseek").join("system.md")).unwrap().contains("你坐在用户旁边"), "the original stays beside it");
        // one of them deleted: it comes back
        std::fs::remove_file(&main).unwrap();
        assert_eq!(h.prepare().unwrap(), ["已创建 prompts/deepseek/system.md"]);
        // a custom provider
        assert_eq!(h.prepare_for("cheap", Api::OpenAi).unwrap().len(), 4);
        assert!(h.prepare_for("cheap", Api::OpenAi).unwrap().is_empty() && h.prompts("cheap", Api::OpenAi).unwrap() == Prompts::default());
        // and all of them at once, with the old ones put aside
        std::fs::write(&main, "edited").unwrap();
        let aside = h.restore().unwrap();
        assert_eq!(std::fs::read_to_string(aside.join(PROMPTS).join("deepseek").join("system.md")).unwrap(), "edited");
        assert_eq!(read("deepseek"), Prompts::of(Api::DeepSeek));
        std::fs::remove_dir_all(&h.0).unwrap();
    }

    /// The folder as an earlier version left it.
    #[test]
    fn an_update_reaches_what_the_user_never_changed() {
        let h = folder("update");
        h.prepare().unwrap();
        let at = |name: &str| h.0.join(name);
        let old = SETTINGS_TEXT.replace("\r\n", "\n").replace("# quick = true ", "quick = true ").replace("watch = false", "watch = true ");
        assert!(old.contains("\nquick = true"));
        let earlier = |own: &str| {
            write_text(&at("defaults/settings.toml"), &old).unwrap();
            write_text(&at(SETTINGS), own).unwrap();
        };
        // never edited: it is the new one, and nothing has to be kept
        earlier(&old);
        assert_eq!(h.prepare().unwrap(), ["已更新 settings.toml"]);
        assert_eq!(read_text(&at(SETTINGS)).unwrap(), SETTINGS_TEXT.replace("\r\n", "\n"));
        assert!(h.prepare().unwrap().is_empty());
        // edited: what the user chose stays, the rest is new, and the file as it was is kept
        earlier(&old.replace("gate = 0.6 ", "gate = 0.75"));
        let said = h.prepare().unwrap();
        assert!(said.len() == 1 && said[0].contains("backup-"), "{said:?}");
        let c = crate::config::Config::load(&at(SETTINGS), None, None).unwrap();
        assert_eq!((c.live.gate, c.live.watch, c.model.quick), (0.75, false, false));
        let kept = std::fs::read_dir(&h.0).unwrap().filter_map(|e| read_text(&e.ok()?.path().join(SETTINGS)).ok()).filter(|t| t.contains("gate = 0.75") && t.contains("\nquick = true")).count();
        assert_eq!(kept, 1);
        assert!(h.prepare().unwrap().is_empty());
        assert_ne!(h.aside().unwrap(), h.aside().unwrap(), "within the same second");
        // prompts: an edited one is left alone, and where the new one is is said
        for own in ["old", "mine"] {
            write_text(&at("defaults/prompts/openai/quick.md"), "old").unwrap();
            write_text(&at("prompts/openai/quick.md"), own).unwrap();
            let said = h.prepare().unwrap();
            assert!(said.len() == 1 && said[0].starts_with("已更新") == (own == "old"), "{said:?}");
            assert_eq!(read_text(&at("prompts/openai/quick.md")).unwrap() == "mine", own == "mine");
        }
        std::fs::remove_dir_all(&h.0).unwrap();
    }

    #[test]
    fn mistakes_name_the_file_and_the_line() {
        let h = folder("wrong");
        h.prepare().unwrap();
        let wrong = |name: &str, text: &str| {
            let path = h.0.join(PROMPTS).join(name);
            std::fs::write(&path, text).unwrap();
            let e = format!("{:#}", h.prompts("deepseek", Api::DeepSeek).unwrap_err());
            std::fs::remove_file(&path).unwrap();
            assert!(e.contains(name), "{e}");
            e
        };
        assert!(wrong("deepseek/system.md", "a\n{{large_image}}\nb\n{{/large_image}}").contains(":2"));
        assert!(wrong("deepseek/system.md", "a\n{{small_image}}\nb").contains("{{/small_image}}"));
        assert!(wrong("deepseek/system.md", "a\n{{/small_image}}").contains(":2"));
        assert!(wrong("deepseek/quick.md", "// nothing left\n").contains("//"));
        assert!(wrong("deepseek/tools.toml", "clik = \"a\"").contains("clik"));
        assert!(wrong("deepseek/tools.toml", "click = \"a\"\ndrag = b\n").contains("line 2"));
        assert!(wrong("deepseek/notes.toml", "think = 5").contains("string"));
        assert!(wrong("live/questions.toml", "live_who = \"a\"").contains("live_who"));
        std::fs::write(h.0.join(PROMPTS).join("deepseek").join("notes.toml"), [0xC4, 0xE3]).unwrap();
        assert!(format!("{:#}", h.prompts("deepseek", Api::DeepSeek).unwrap_err()).contains("UTF-8"));
        std::fs::remove_dir_all(&h.0).unwrap();
    }
}
