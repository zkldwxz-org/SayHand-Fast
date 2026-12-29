//! What is kept about the user, on this PC only: their preferences, one short text that goes along with every conversation, and for some days
//! what they asked for and what came of it, which leaves the PC only when the model looks it up. Both lie beside the keys and not beside the
//! program, so the next version finds them.
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Days, Local, NaiveDate};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

/// The longest preferences, in characters. They are read with every step.
pub const MOST: usize = 1000;
/// So much of the records is shown at a time, in characters.
const SHOWN: usize = 6000;
/// And so much of one task is kept.
const SAID: usize = 300;
const TEXT: usize = 300;
const TEXTS: usize = 6;

const PREFERENCES: &str = "preferences.txt";
const HISTORY: &str = "history";
const DATE: &str = "%Y-%m-%d";

/// How often the records in this folder were cleared since the program started.
static CLEARED: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

/// A task that is over, as it is kept.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub said: String,
    pub name: Option<String>,
    /// Programs that were opened.
    pub opened: Vec<String>,
    pub steps: usize,
    pub notes: Vec<String>,
    pub answers: Vec<String>,
    pub ending: &'static str,
}

#[derive(Clone, Debug)]
pub struct Memory {
    dir: PathBuf,
    /// 0: nothing is recorded.
    days: u32,
}

/// The beginning and the end of a text that is too long.
fn both_ends(s: &str, most: usize) -> String {
    let n = s.chars().count();
    if n <= most {
        return s.into();
    }
    let first = most * 2 / 3;
    let part = |from, n| s.chars().skip(from).take(n).collect::<String>();
    format!("{} … {}", part(0, first), part(n - (most - first), most))
}

/// Without passwords and keys, as far as they can be recognised.
pub fn hide(s: &str) -> String {
    const HIDDEN: &str = "[不记]";
    static AUTH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?-u:\b)(Bearer|Basic)(\s+)([A-Za-z0-9_\-.~+/]{4,}=*)").expect("a pattern"));
    static NAMED: LazyLock<Regex> = LazyLock::new(|| {
        let what = "密码|口令|验证码|密钥|passwords?|passcode|passwd|api ?keys?";
        Regex::new(&format!(r#"(?i)({what})((?:\s|是|为|就|叫|改成|设成|换成|等于|is|was|[:：=“”"'，,])*)([\x21-\x7e]{{4,}}|[零〇一二两三四五六七八九幺]{{4,}})"#)).expect("a pattern")
    });
    // Chinese letters count as parts of a word, and a number may stand right behind one
    static KEYS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?-u:\b)(?:(?:sk|pk|ghp|gho|github_pat|xox[a-z]|hf|npm|pypi)[-_][A-Za-z0-9_\-*.]{8,}|AIza[0-9A-Za-z_\-]{16,}|AKIA[0-9A-Z]{16}(?-u:\b)|eyJ[A-Za-z0-9_\-]{4,}\.[A-Za-z0-9_\-]{4,}\.[A-Za-z0-9_\-]*)").expect("a pattern")
    });
    static CARDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?-u:\b)[0-9](?:[ -]?[0-9]){12,18}(?-u:\b)").expect("a pattern"));
    static LONG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9_\-]{24,}").expect("a pattern"));
    let s = AUTH.replace_all(s, |c: &regex::Captures| {
        let is_bearer = c[1].eq_ignore_ascii_case("bearer");
        let tok = &c[3];
        let looks_b64 = tok.len() >= 8 && (tok.chars().any(|ch| !ch.is_ascii_alphabetic()) || (tok.chars().any(|ch| ch.is_ascii_uppercase()) && tok.chars().any(|ch| ch.is_ascii_lowercase())));
        if is_bearer || looks_b64 { format!("{}{}{HIDDEN}", &c[1], &c[2]) } else { c[0].to_string() }
    });
    let s = KEYS.replace_all(&s, HIDDEN);
    let s = NAMED.replace_all(&s, |c: &regex::Captures| {
        // "password settings" is about passwords, "password is sesame" is one
        let one = !c[2].trim().is_empty() || c[3].chars().any(|c| !c.is_ascii_alphabetic());
        if one { format!("{}{}{HIDDEN}", &c[1], &c[2]) } else { c[0].to_string() }
    });
    let s = CARDS.replace_all(&s, HIDDEN);
    // letters and digits mixed at such a length are nothing anybody says
    LONG.replace_all(&s, |c: &regex::Captures| {
        let t = &c[0];
        let has = |f: fn(&char) -> bool| t.chars().filter(f).count();
        if has(char::is_ascii_digit) >= 4 && has(char::is_ascii_alphabetic) >= 4 { HIDDEN.to_string() } else { t.to_string() }
    })
    .into_owned()
}

/// What the user wants to be different about their preferences, as a model has understood it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    pub add: Vec<String>,
    /// Lines by their numbers, counted from 1.
    pub remove: Vec<usize>,
}

/// The new text, what was added and what was taken away. Whatever was not named stays as it is, letter by letter.
pub fn changed(old: &str, c: &Change) -> (String, Vec<String>, Vec<String>) {
    let (mut kept, mut gone, mut new) = (vec![], vec![], vec![]);
    for (i, l) in lines(old).enumerate() {
        if c.remove.contains(&(i + 1)) { gone.push(l.to_string()) } else { kept.push(l.to_string()) }
    }
    for l in c.add.iter().flat_map(|l| l.lines()) {
        let l = l.trim().trim_start_matches(['-', '*', '•', '·']).trim().trim_end_matches('。').to_string();
        // one that has something secret in it is of no use without it
        if l.is_empty() || hide(&l) != l || kept.contains(&l) {
            continue;
        }
        // taken away and put back is no change
        if let Some(i) = gone.iter().position(|g| *g == l) { drop(gone.remove(i)) } else { new.push(l.clone()) }
        kept.push(l);
    }
    (kept.join("\n"), new, gone)
}

/// The preferences one by one.
pub fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty())
}

impl Memory {
    /// Where the keys are.
    pub fn usual(days: u32) -> Option<Self> {
        Some(Self::at(crate::key::Safe::usual()?.folder(), days))
    }

    pub fn at(dir: &Path, days: u32) -> Self {
        Self { dir: dir.into(), days }
    }

    pub fn records(&self) -> bool {
        self.days > 0
    }

    // ---- preferences ----

    /// Empty: there are none.
    pub fn preferences(&self) -> String {
        crate::prompts::read_text(&self.dir.join(PREFERENCES)).map(|t| t.trim().into()).unwrap_or_default()
    }

    /// Tells whether the file has changed. None: there is none.
    pub fn stamp(&self) -> Option<(SystemTime, u64)> {
        let f = std::fs::metadata(self.dir.join(PREFERENCES)).ok()?;
        Some((f.modified().ok()?, f.len()))
    }

    pub fn set_preferences(&self, text: &str) -> Result<()> {
        let (text, path) = (hide(&text.replace("\r\n", "\n")), self.dir.join(PREFERENCES));
        let text = text.trim();
        if text.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e).with_context(|| format!("无法删除 {}", path.display())),
                _ => Ok(()),
            };
        }
        let n = text.chars().count();
        if n > MOST {
            bail!("偏好最长 {MOST} 字，现在 {n} 字");
        }
        std::fs::create_dir_all(&self.dir)?;
        // whoever reads it at this moment gets the old one or the new one, never half of it
        let part = path.with_extension("part");
        crate::prompts::write_text(&part, text)?;
        std::fs::rename(&part, &path).with_context(|| format!("无法写入 {}", path.display()))
    }

    // ---- what was done ----

    fn file(&self, day: NaiveDate) -> PathBuf {
        self.dir.join(HISTORY).join(format!("{}.jsonl", day.format(DATE)))
    }

    /// The first day that is still kept. Whatever is recorded stays for at least so many times 24 hours.
    fn first(&self, today: NaiveDate) -> NaiveDate {
        today.checked_sub_days(Days::new(self.days.into())).unwrap_or(NaiveDate::MIN)
    }

    /// All days there is something about, whether they are too old or not. Only our own files count.
    fn all_days(&self) -> Vec<NaiveDate> {
        let files = std::fs::read_dir(self.dir.join(HISTORY)).into_iter().flatten().flatten();
        let mut all: Vec<_> = files.filter_map(|f| NaiveDate::parse_from_str(f.file_name().to_str()?.strip_suffix(".jsonl")?, DATE).ok()).collect();
        all.sort();
        all
    }

    /// The days that can be looked up, oldest first.
    pub fn days(&self, today: NaiveDate) -> Vec<NaiveDate> {
        let first = self.first(today);
        self.all_days().into_iter().filter(|d| self.records() && *d >= first).collect()
    }

    /// Delete what is too old.
    pub fn drop_old(&self, today: NaiveDate) {
        let first = self.first(today);
        for d in self.all_days().into_iter().filter(|d| !self.records() || *d < first) {
            let _ = std::fs::remove_file(self.file(d));
        }
    }

    pub fn any(&self) -> bool {
        !self.all_days().is_empty()
    }

    /// Forget everything that was done, and tell whoever is at work.
    pub fn clear(&self) -> Result<()> {
        for d in self.all_days() {
            let f = self.file(d);
            std::fs::remove_file(&f).with_context(|| format!("无法删除 {}", f.display()))?;
        }
        *CLEARED.lock().unwrap_or_else(|e| e.into_inner()).entry(self.dir.clone()).or_default() += 1;
        Ok(())
    }

    /// Goes up with every clearing: whoever is at work forgets what it knows of the records, too.
    pub fn cleared(&self) -> u64 {
        CLEARED.lock().unwrap_or_else(|e| e.into_inner()).get(&self.dir).copied().unwrap_or(0)
    }

    pub fn record(&self, from: DateTime<Local>, to: DateTime<Local>, e: &Entry) -> Result<()> {
        if !self.records() {
            return Ok(());
        }
        let day = to.date_naive();
        if !self.file(day).exists() {
            self.drop_old(day);
        }
        // the newest ones say what came of it
        let texts = |all: &[String]| all[all.len().saturating_sub(TEXTS)..].iter().map(|t| hide(&both_ends(t.trim(), TEXT))).collect::<Vec<_>>();
        let time = |t: DateTime<Local>| t.format("%Y-%m-%d %H:%M").to_string();
        let line = json!({"from": time(from), "to": time(to), "said": both_ends(&hide(e.said.trim()), SAID), "name": e.name.as_deref().map(hide), "opened": e.opened, "steps": e.steps,
            "notes": texts(&e.notes), "answers": texts(&e.answers), "ending": e.ending});
        std::fs::create_dir_all(self.dir.join(HISTORY))?;
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.file(day))?;
        f.write_all(format!("{line}\n").as_bytes())?;
        Ok(())
    }

    /// What was done on these days, for the model; the newest of it if there is too much.
    pub fn told(&self, from: NaiveDate, to: NaiveDate, today: NaiveDate) -> String {
        let (from, to) = (from.min(to), from.max(to));
        let kept = self.days(today);
        let mut all: Vec<String> = vec![];
        for d in kept.iter().filter(|d| (from..=to).contains(*d)) {
            let text = std::fs::read(self.file(*d)).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
            all.extend(text.lines().filter_map(|l| serde_json::from_str(l).ok()).map(|v| in_words(&v)));
        }
        let days = |all: &[NaiveDate]| all.iter().map(|d| d.format(DATE).to_string()).collect::<Vec<_>>().join(", ");
        let there = if kept.is_empty() { "nothing has been recorded yet".into() } else { format!("there are records of {}", days(&kept)) };
        if all.is_empty() {
            return format!("no records from {} to {}; {there}, older ones are deleted after {} days", from.format(DATE), to.format(DATE), self.days);
        }
        let (mut room, mut first) = (SHOWN, all.len());
        while first > 0 && all[first - 1].chars().count() <= room {
            first -= 1;
            room -= all[first].chars().count();
        }
        let left = if first > 0 { format!("\n({first} earlier ones are left out; ask for fewer days to see them)") } else { String::new() };
        format!("what the user did with you, oldest first. This is what was, nobody asks for any of it now:{left}\n{}", all[first..].join("\n"))
    }
}

/// One record as a line for the model.
fn in_words(v: &Value) -> String {
    let s = |k: &str| v[k].as_str().unwrap_or("");
    let list = |k: &str| v[k].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>();
    let mut out = format!("- {} to {}. The user said: {}.", s("from"), s("to").split(' ').next_back().unwrap_or(""), s("said").replace('\n', " / "));
    let mut add = |what: &str, text: String| if !text.is_empty() { out += &format!(" {what}: {}.", text.replace('\n', " / ")) };
    add("You called it", s("name").into());
    add("You opened", list("opened").join(", "));
    add("You noted", list("notes").join("; "));
    add("You answered", list("answers").join("; "));
    let steps = v["steps"].as_u64().unwrap_or(0);
    out + &format!(" {steps} step{}. {}", if steps == 1 { "" } else { "s" }, s("ending"))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use chrono::TimeZone;

    /// A folder that is gone with this.
    pub struct Folder(pub PathBuf);

    impl Folder {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("sayhand-memory-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
        pub fn memory(&self, days: u32) -> Memory {
            Memory::at(&self.0, days)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, DATE).unwrap()
    }

    fn at(d: &str, h: u32) -> DateTime<Local> {
        Local.from_local_datetime(&day(d).and_hms_opt(h, 5, 0).unwrap()).unwrap()
    }

    fn entry(said: &str) -> Entry {
        Entry { said: said.into(), ending: "It was finished.", steps: 3, ..Entry::default() }
    }

    #[test]
    fn preferences_are_one_short_text() {
        let f = Folder::new("preferences");
        let m = f.memory(7);
        assert_eq!(m.preferences(), "");
        m.set_preferences("").unwrap();
        m.set_preferences(" 少说话\r\n以后别开 Edge\r\n\r\n").unwrap();
        assert_eq!(m.preferences(), "少说话\n以后别开 Edge");
        let e = m.set_preferences(&"字".repeat(MOST + 1)).unwrap_err().to_string();
        assert!(e.contains("1000") && e.contains("1001"), "{e}");
        assert_eq!(m.preferences(), "少说话\n以后别开 Edge", "and the old ones stay");
        m.set_preferences(&"字".repeat(MOST)).unwrap();
        assert_eq!(m.preferences().chars().count(), MOST);
        // whoever clears the records does not want to be asked everything again
        m.clear().unwrap();
        assert!(!m.preferences().is_empty());
        m.set_preferences(" \n").unwrap();
        assert!(m.preferences().is_empty() && !f.0.join(PREFERENCES).exists());
    }

    #[test]
    fn only_what_is_named_changes() {
        let old = "少说话\n以后别开 Edge\n\n多等我确认";
        let change = |add: &[&str], remove: &[usize]| changed(old, &Change { add: add.iter().map(|s| s.to_string()).collect(), remove: remove.to_vec() });
        let all = |s: &[&str]| s.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(change(&[], &[]), ("少说话\n以后别开 Edge\n多等我确认".into(), vec![], vec![]));
        assert_eq!(change(&["- 多说几句。", " "], &[1]), ("以后别开 Edge\n多等我确认\n多说几句".into(), all(&["多说几句"]), all(&["少说话"])));
        assert_eq!(change(&["少说话"], &[3, 9, 0]), ("少说话\n以后别开 Edge".into(), vec![], all(&["多等我确认"])), "it is there already, and there is no ninth");
        assert_eq!(change(&["少说话"], &[1]).1.len() + change(&["少说话"], &[1]).2.len(), 0, "taken away and put back");
        assert_eq!(change(&["我的密码是 hunter2", "说人话"], &[]).1, all(&["说人话"]));
        assert_eq!(change(&[], &[1, 2, 3]).0, "");
        assert_eq!(changed("", &Change { add: all(&["说人话"]), remove: vec![1] }), ("说人话".into(), all(&["说人话"]), vec![]));
    }

    #[test]
    fn passwords_and_keys_are_not_kept() {
        for s in [
            "帮我登录，密码是 hunter2!",
            "密码是 p@ss(w0rd)+=123",
            "密码：一二三四五六",
            "验证码482913",
            "my password is Tr0ub4dor",
            "把 key 换成 sk-proj-Ab12_cd34EF",
            "卡号6222 0212 3456 7890 123",
            "填 ghp_a1B2c3D4e5F6g7H8",
            "填 a1B2c3D4e5F6g7H8i9J0k1L2m3",
            "Authorization: Bearer tok_secret_987654",
            "Authorization: Basic dXNlcjpwYXNz",
            "token eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.dozjgNryP4J3jVmNHl0w5N_XgL0n3I9PlFUP0THsR8U",
            "Google key AIzaSyDaGmWKa4JsXZ-HjGw7ISLn_3namBGewQe",
            "AWS key AKIAIOSFODNN7EXAMPLE",
            "HF token hf_aBcDeFgHiJkLmNoPqR",
            "npm token npm_aBcDeFgHiJkLmNoPqR",
            "PyPI token pypi-AgEIcHlwaS5vcmcCJGY",
        ] {
            let h = hide(s);
            assert!(h.contains("[不记]"), "{s} -> {h}");
            for secret in [
                "hunter2",
                "w0rd)+=123",
                "一二三四",
                "482913",
                "Tr0ub4dor",
                "Ab12",
                "3456",
                "a1B2",
                "tok_secret_987654",
                "dXNlcjpwYXNz",
                "eyJhbGci",
                "AIzaSyDa",
                "AKIAIOSFODNN7EXAMPLE",
                "hf_aBcDeF",
                "npm_aBcDeF",
                "pypi-AgEI",
            ] {
                assert!(!h.contains(secret), "{s} -> {h}");
            }
        }
        for s in [
            "比较三家显卡的价格",
            "忘记密码怎么办",
            "打开 RTX 5090 的页面",
            "改一下密码设置",
            "电话 13800138000",
            "open the password settings",
            "Basic settings for the app",
            "2026-12-27 的会议",
            "看 this-is-a-rather-long-name-of-a-file",
        ] {
            assert_eq!(hide(s), s);
        }
    }

    #[test]
    fn set_preferences_redacts_secrets() {
        let f = Folder::new("preferences-redact");
        let m = f.memory(7);
        m.set_preferences("以后少说话\n密码是 hunter2!\nAuthorization: Bearer my_secret_token\nAWS AKIAIOSFODNN7EXAMPLE").unwrap();
        let saved = m.preferences();
        assert!(saved.contains("以后少说话"), "{saved}");
        assert!(saved.contains("[不记]"), "{saved}");
        for secret in ["hunter2", "my_secret_token", "AKIAIOSFODNN7EXAMPLE"] {
            assert!(!saved.contains(secret), "{saved}");
        }
    }

    #[test]
    fn what_was_done_is_there_for_some_days() {
        let f = Folder::new("history");
        let m = f.memory(7);
        let today = day("2026-12-27");
        assert!(m.told(today, today, today).starts_with("no records from 2026-12-27 to 2026-12-27; nothing has been recorded yet"));
        for (d, said) in [("2026-12-19", "太久以前"), ("2026-12-20", "一周前"), ("2026-12-26", "昨天的事"), ("2026-12-27", "今天的事")] {
            m.record(at(d, 14), at(d, 15), &entry(said)).unwrap();
        }
        assert_eq!(m.days(today), [day("2026-12-20"), day("2026-12-26"), today]);
        assert!(!m.file(day("2026-12-19")).exists() && m.file(day("2026-12-20")).exists(), "the first record of a day clears up");
        let yesterday = m.told(day("2026-12-26"), day("2026-12-26"), today);
        assert!(yesterday.contains("2026-12-26 14:05 to 15:05. The user said: 昨天的事. 3 steps. It was finished.") && !yesterday.contains("今天的事"), "{yesterday}");
        let both = m.told(today, day("2026-12-26"), today);
        assert!(both.find("昨天的事").unwrap() < both.find("今天的事").unwrap(), "in the order in which it was, whichever day was named first");
        let none = m.told(day("2026-12-22"), day("2026-12-23"), today);
        assert!(none.contains("2026-12-20, 2026-12-26, 2026-12-27") && none.contains("after 7 days"), "{none}");
        // what is too old is not told, even if nobody has cleared up yet
        assert!(m.told(day("2026-12-20"), day("2026-12-20"), day("2026-12-28")).starts_with("no records"));
        assert!(m.any());
        let before = m.cleared();
        m.clear().unwrap();
        assert!(!m.any() && m.cleared() > before && f.memory(3).cleared() == m.cleared());
    }

    #[test]
    fn a_record_has_what_there_is_to_say_and_no_more() {
        let f = Folder::new("record");
        let m = f.memory(7);
        let d = "2026-12-27";
        let long = format!("开头{}结尾", "很长".repeat(400));
        let notes: Vec<String> = (0..20).map(|n| format!("第{n}条")).collect();
        let e = Entry { said: long, name: Some("比较价格".into()), opened: vec!["Google Chrome".into()], steps: 1, notes, answers: vec!["最便宜的是第二家\n30 元".into(), "密码是 hunter2".into()], ending: "It was finished." };
        m.record(at(d, 9), at(d, 9), &e).unwrap();
        let t = m.told(day(d), day(d), day(d));
        assert!(t.contains("开头") && t.contains("结尾") && t.contains("You called it: 比较价格.") && t.contains("You opened: Google Chrome."), "{t}");
        assert!(t.contains("第19条") && !t.contains("第13条") && t.contains("第二家 / 30 元") && !t.contains("hunter2") && t.contains(" 1 step. "), "{t}");
        assert!(t.chars().count() < 800, "{}", t.chars().count());
        // a day with a lot of tasks shows the newest, and says so
        for n in 0..100 {
            m.record(at(d, 10), at(d, 10), &entry(&format!("第{n}件：{}", "字".repeat(100)))).unwrap();
        }
        let t = m.told(day(d), day(d), day(d));
        assert!(t.chars().count() < SHOWN + 300 && t.contains("第99件") && !t.contains("第1件") && t.contains("earlier ones are left out"), "{}", t.chars().count());
        // a line that was cut off when the power went does not spoil the rest
        std::fs::OpenOptions::new().append(true).open(m.file(day(d))).unwrap().write_all(b"{\"from\": \"2026").unwrap();
        assert!(m.told(day(d), day(d), day(d)).contains("第99件"));
    }

    #[test]
    fn no_days_means_no_records() {
        let f = Folder::new("none");
        let (d, today) = ("2026-12-27", day("2026-12-27"));
        f.memory(7).record(at(d, 9), at(d, 9), &entry("之前的")).unwrap();
        let m = f.memory(0);
        m.record(at(d, 9), at(d, 9), &entry("不记")).unwrap();
        assert!(m.days(today).is_empty() && m.any());
        m.drop_old(today);
        assert!(!m.any(), "and those from before are gone");
        // nothing but our own files is touched
        std::fs::write(f.0.join(HISTORY).join("mine.txt"), "x").unwrap();
        m.drop_old(today);
        m.clear().unwrap();
        assert!(f.0.join(HISTORY).join("mine.txt").exists());
    }
}
