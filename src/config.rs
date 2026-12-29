use crate::key::Key;
use crate::prompts::{LIVE, read_text};
use anyhow::{Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use toml::{Table, Value};

macro_rules! section {
    ($name:ident { $($f:ident : $t:ty = $d:expr),* $(,)? }) => {
        #[derive(Clone, Debug, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name { $(pub $f: $t),* }
        impl Default for $name { fn default() -> Self { Self { $($f: $d),* } } }
    };
}

/// A section whose lines may all be missing: what is not there is taken from somewhere else.
macro_rules! lines {
    ($name:ident { $($(#[$m:meta])* $f:ident : $t:ty),* $(,)? }) => {
        #[derive(Clone, Debug, Default, Deserialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct $name { $($(#[$m])* pub $f: Option<$t>),* }
    };
}

/// How the pointer goes from one place to the next. Slow is for watching what it does; what it does and how long it looks at the screen is
/// the same. There used to be three of them, and their names are still understood.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Speed {
    #[serde(alias = "deliberate")]
    Slow,
    #[serde(alias = "balanced")]
    Fast,
}

/// What the program does differently when OpenAI is asked.
const FOR_OPENAI: &str = include_str!("../defaults/openai.toml");

/// The two values of `tier` that OpenAI's window offers.
pub const FAST: &str = "fast";
pub const STANDARD: &str = "default";

/// What the user reads: the interface, and what is written to them.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// That of Windows.
    Auto,
    Zh,
    En,
}

impl Language {
    pub fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Zh => "zh",
            Self::En => "en",
        }
    }
}

/// The one that comes of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Lang {
    #[default]
    Zh,
    En,
}

impl Lang {
    /// What Windows shows its own windows in. Whoever does not read Chinese gets English.
    fn of_windows() -> Self {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        const CHINESE: u16 = 4;
        // tests must not depend on where they run
        if cfg!(test) || unsafe { GetUserDefaultUILanguage() } & 0x3FF == CHINESE { Self::Zh } else { Self::En }
    }

    pub fn name(self) -> &'static str {
        self.pick("zh", "en")
    }

    pub fn pick<T>(self, zh: T, en: T) -> T {
        if self == Self::Zh { zh } else { en }
    }
}

section!(App { language: Language = Language::Auto });
section!(Memory { keep_days: u32 = 7 });
section!(Hotkeys { toggle: String = "ctrl+alt+shift+f9".into(), confirm: String = "ctrl+alt+shift+enter".into(), talk: String = "f8".into() });
section!(Audio { microphone: String = String::new() });
section!(Mouse { size: u32 = 20, rest_s: f64 = 4.0, speed: Speed = Speed::Fast, still_ms: u64 = 50, patience_ms: u64 = 2000, stroke_ms: u64 = 60 });
section!(Model { provider: String = OPENAI.into(), session: bool = true, quick: bool = true, film: bool = true, max_parallel: usize = 3, hedge_ms: u64 = 8000 });

// USD per 1M tokens of a model the program does not know; all 0: its own table counts.
section!(Price { input: f64 = 0.0, cached: f64 = 0.0, written: f64 = 0.0, output: f64 = 0.0 });

/// The built-in providers. A custom one names the one whose protocol it speaks.
pub const OPENAI: &str = "openai";
/// What listens all the time when OpenAI does it.
pub const GPT_LIVE: &str = "gpt-live-1.2";
pub const DEEPSEEK: &str = "deepseek";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Api {
    /// Remembers the conversation as long as the connection lives.
    OpenAi,
    /// Remembers nothing: every question brings the whole conversation along.
    DeepSeek,
}

impl Api {
    pub fn named(name: &str) -> Option<Self> {
        [(OPENAI, Self::OpenAi), (DEEPSEEK, Self::DeepSeek)].into_iter().find(|(n, _)| n.eq_ignore_ascii_case(name.trim())).map(|(_, a)| a)
    }

    pub fn name(self) -> &'static str {
        if self == Self::OpenAi { OPENAI } else { DEEPSEEK }
    }
}

/// What pays for the requests to the model.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AuthMode {
    ApiKey,
    /// The user's ChatGPT plan, through Sign in with ChatGPT.
    Chatgpt,
}

/// The only address a ChatGPT token may be sent to.
pub const OPENAI_URL: &str = "https://api.openai.com/v1";
const DEEPSEEK_URL: &str = "https://api.deepseek.com";

lines!(ProviderLines {
    api: String,
    /// Only in files of an earlier version. It means nothing any more.
    #[allow(dead_code)]
    preset: String,
    auth: AuthMode,
    model: String,
    effort: String,
    think: String,
    tier: String,
    small_height: u32,
    halves: bool,
    show_press: bool,
    second_look: bool,
    ahead: bool,
    twice: bool,
    plain_after_ms: u64,
    keep_tokens: u64,
    url: String,
    key_env: String,
    live: String,
    transcribe: String,
    price: Price,
});

/// The model that looks at the screen and works the mouse and the keyboard, and what goes with it.
#[derive(Clone, Debug)]
pub struct Provider {
    pub name: String,
    pub api: Api,
    pub auth: AuthMode,
    pub model: String,
    pub effort: String,
    pub think: String,
    /// Empty: there is nothing to choose.
    pub tier: String,
    pub small_height: u32,
    /// Both halves of the screen go along with every picture, larger.
    pub halves: bool,
    /// After a click that changed nothing on the screen, the place goes along with the next picture, enlarged.
    pub show_press: bool,
    /// Before something small is pressed, the place is looked at once more, enlarged. Only with DeepSeek, which has to say what is small.
    pub second_look: bool,
    /// Think about the first step while somebody still has to say whether the words are enough to begin with, or were meant for us.
    pub ahead: bool,
    /// Every question about the screen is asked twice at the same time, and the quicker answer counts.
    pub twice: bool,
    /// If nothing has come of a question after so long, because it thinks, it is asked again without thinking; 0: never. Only with DeepSeek:
    /// OpenAI would have to read the conversation anew.
    pub plain_after_ms: u64,
    pub keep_tokens: u64,
    pub url: String,
    /// The environment variable the key is in.
    pub key_env: String,
    /// The model that listens all the time. Empty: the microphone is only open while the user holds a key. The name of DeepSeek: it is always
    /// open, but without such a model, see `hears_all`.
    pub live: String,
    /// Who writes down what is said, unless `live` is a model that listens by itself.
    pub transcribe: String,
    pub price: Price,
    /// The strict address has turned us down, and the usual one has not.
    pub loose: Arc<AtomicBool>,
}

/// Where a part of an API is, whether the address was written with a slash at its end or not.
pub fn at(url: &str, path: &str) -> String {
    format!("{}/{path}", url.trim_end_matches('/'))
}

impl Provider {
    /// As the program is delivered.
    fn of(api: Api) -> Self {
        let s = String::from;
        match api {
            Api::OpenAi => Self {
                name: s(OPENAI), api, auth: AuthMode::ApiKey, model: s("gpt-6.1-terra"), effort: s("none"), think: s("medium"), tier: s("fast"), small_height: 600, halves: false, show_press: false, second_look: false, ahead: false, twice: false, plain_after_ms: 0, keep_tokens: 32_000,
                url: s(OPENAI_URL), key_env: s("OPENAI_API_KEY"), live: String::new(), transcribe: s(OPENAI), price: Price::default(), loose: Arc::default(),
            },
            Api::DeepSeek => Self {
                name: s(DEEPSEEK), api, auth: AuthMode::ApiKey, model: s("deepseek-flash"), effort: s("none"), think: s("high"), tier: String::new(), small_height: 0, halves: false, show_press: true, second_look: true, ahead: false, twice: false, plain_after_ms: 0, keep_tokens: 48_000,
                url: s(DEEPSEEK_URL), key_env: s("DEEPSEEK_API_KEY"), live: String::new(), transcribe: s(DEEPSEEK), price: Price::default(), loose: Arc::default(),
            },
        }
    }

    pub fn at(&self, path: &str) -> String {
        at(&self.url, path)
    }

    /// The address at which DeepSeek keeps to the functions as they are described; at the usual one it is free to write something else. There is
    /// nothing else at this address: no list of models and no speech.
    pub fn strict(&self) -> Option<String> {
        let official = self.api == Api::DeepSeek && self.url.trim_end_matches('/') == DEEPSEEK_URL;
        (official && !self.loose.load(Ordering::Relaxed)).then(|| at(DEEPSEEK_URL, "beta/responses"))
    }

    /// For the user: which provider, and what pays for it.
    pub fn label(&self) -> String {
        if self.auth == AuthMode::Chatgpt { format!("{} (ChatGPT plan)", self.name) } else { self.name.clone() }
    }

    /// It thinks before every answer, long enough that nothing is heard of it for a while.
    pub fn ponders(&self) -> bool {
        !matches!(self.effort.as_str(), "" | "none" | "minimal" | "low")
    }
}

impl Default for Provider {
    fn default() -> Self {
        Self::of(Api::OpenAi)
    }
}

section!(LiveLines { watch: bool = false, decide: String = "gpt-6-luna".into(), gate: f64 = 0.6, deepseek_gate: f64 = 0.5, act_gate: f64 = 0.3, open_apps: bool = false, open_gate: f64 = 0.8, ask_every_ms: u64 = 1000, pause_ms: u64 = 700, open_task: bool = true, task_talk_s: u64 = 120, task_quiet_s: u64 = 600, url: Option<String> = None, key_env: Option<String> = None });

/// How the model that listens is reached, and what it does.
#[derive(Clone, Debug, Default)]
pub struct Live {
    pub model: String,
    pub watch: bool,
    pub decide: String,
    pub url: String,
    pub key_env: String,
    /// The programs it is asked about after every piece of speech: which of them is to be opened now? Empty: it is not asked.
    pub apps: std::sync::Arc<Vec<String>>,
}

lines!(TranscribeLines { model: String, streaming_model: String, streaming_delay: String, url: String, key_env: String, languages: Vec<String>, keywords: Vec<String>, usd_per_hour: f64, streaming_usd_per_hour: f64 });

/// Turns speech into text.
#[derive(Clone, Debug)]
pub struct Transcribe {
    pub api: Api,
    pub model: String,
    pub url: String,
    pub key_env: String,
    /// What is likely to be spoken; empty: it finds out by itself.
    pub languages: Vec<String>,
    /// Names it should know how to write.
    pub keywords: Vec<String>,
    pub usd_per_hour: f64,
    /// Writes down what is said while it is still being said. Empty: `model` does so at every pause.
    pub streaming_model: String,
    /// How long it waits for more before it is sure of a word.
    pub streaming_delay: String,
    pub streaming_usd_per_hour: f64,
}

section!(Budget { daily_usd: f64 = 0.0, total_usd: f64 = 0.0 });

impl Budget {
    /// The user's own runs only count. Runs with test material, which nobody may be watching, stop at 3 USD a day unless the config names a limit.
    pub fn for_tests(&self) -> Self {
        if self.daily_usd > 0.0 || self.total_usd > 0.0 { self.clone() } else { Self { daily_usd: 3.0, total_usd: 0.0 } }
    }
}
section!(Screen { stop_button: bool = true, fps: u32 = 30, jpeg_quality: u8 = 85, quiet_ms: u64 = 150, first_change_ms: u64 = 350, max_settle_ms: u64 = 1500 });
section!(Session { ask_first: bool = true, away_s: u64 = 1800, task_clear_s: u64 = 45, go_on_s: f64 = 3.0, wait_screen_s: u64 = 600 });
section!(Log { dir: String = "logs".into(), text: bool = false, thoughts: bool = false, keep_days: u64 = 14, max_total_mb: u64 = 200 });

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub app: App,
    pub memory: Memory,
    pub hotkeys: Hotkeys,
    pub audio: Audio,
    pub mouse: Mouse,
    pub model: Model,
    /// Everything that is written down about providers, by their names.
    #[serde(rename = "provider")]
    providers: BTreeMap<String, ProviderLines>,
    /// The one that is used.
    #[serde(skip)]
    pub provider: Provider,
    pub live: LiveLines,
    transcribe: BTreeMap<String, TranscribeLines>,
    pub budget: Budget,
    pub screen: Screen,
    pub session: Session,
    pub log: Log,
    /// The .env file that may hold keys.
    #[serde(skip)]
    pub env_file: std::path::PathBuf,
}

impl Config {
    /// Files and folders named in the settings, seen from the folder these are in.
    pub fn beside(mut self, dir: &Path) -> Self {
        self.log.dir = dir.join(&self.log.dir).to_string_lossy().into_owned();
        self.env_file = dir.join(".env");
        self
    }

    /// The language the user reads.
    pub fn lang(&self) -> Lang {
        match self.app.language {
            Language::Auto => Lang::of_windows(),
            Language::Zh => Lang::Zh,
            Language::En => Lang::En,
        }
    }

    /// The key in this variable.
    pub fn key(&self, name: &str) -> Result<Key> {
        Key::load(name, &self.env_file)
    }

    /// As the program is delivered.
    pub fn delivered() -> Self {
        Self::parse(include_str!("../defaults/settings.toml"), None).and_then(|c| c.settle(None)).expect("the settings that come with the program")
    }

    /// `provider`, `auth`: what the command line says, whatever is in the file.
    pub fn load(path: &Path, provider: Option<&str>, auth: Option<AuthMode>) -> Result<Self> {
        let text = read_text(path)?;
        let c = Self::parse(&text, provider).and_then(|c| c.settle(auth));
        c.or_else(|e| bail!("{}\n{}", path.display(), e.trim_end()))
    }

    /// What the file leaves open is as the program is delivered, which is not in everything the same for every provider.
    fn parse(text: &str, provider: Option<&str>) -> Result<Self, String> {
        // on its own first: only then a mistake is reported with its line
        let mut c: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        if let Some(p) = provider {
            c.model.provider = p.into();
        }
        // a provider that does not exist is reported later
        if !c.named(&c.model.provider).is_ok_and(|p| p.api == Api::OpenAi) {
            return Ok(c);
        }
        let (mut all, more): (Table, Table) = (toml::from_str(text).map_err(|e| e.to_string())?, toml::from_str(FOR_OPENAI).map_err(|e| e.to_string())?);
        fill(&mut all, &more);
        let name = std::mem::take(&mut c.model.provider);
        c = all.try_into().map_err(|e: toml::de::Error| e.to_string())?;
        c.model.provider = name;
        Ok(c)
    }

    /// Find the provider that is wanted, and look whether it all can work.
    fn settle(mut self, auth: Option<AuthMode>) -> Result<Self, String> {
        self.provider = self.named(&self.model.provider)?;
        self.provider.auth = auth.unwrap_or(self.provider.auth);
        self.check()?;
        Ok(self)
    }

    /// What is written down about this provider, completed by what the program is delivered with.
    pub fn named(&self, name: &str) -> Result<Provider, String> {
        let name = name.trim();
        let found = self.providers.iter().find(|(n, _)| n.trim().eq_ignore_ascii_case(name));
        let Some(api) = found.and_then(|(_, l)| l.api.as_deref()).map_or_else(|| Api::named(name), Api::named) else {
            return Err(match found {
                None => {
                    let mut all: Vec<_> = [OPENAI, DEEPSEEK].map(String::from).into_iter().chain(self.providers.keys().cloned()).collect();
                    all.sort();
                    all.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
                    format!("[model] provider = \"{name}\" 未定义，可用：{}", all.join("、"))
                }
                Some((n, _)) => format!("[provider.{n}] api 应为 {OPENAI} 或 {DEEPSEEK}"),
            });
        };
        let (base, l) = (Provider::of(api), found.map(|f| f.1.clone()).unwrap_or_default());
        let own = Api::named(name).is_none();
        if own && (name.eq_ignore_ascii_case(LIVE) || name.is_empty() || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|', '.'])) {
            return Err(format!("[provider.{name}]：名称不能用作文件夹名（对应 prompts/<name>/）"));
        }
        Ok(Provider {
            name: if own { found.map_or(name, |f| f.0).trim().into() } else { api.name().into() },
            api,
            auth: l.auth.unwrap_or(base.auth),
            model: l.model.unwrap_or(base.model),
            effort: l.effort.unwrap_or(base.effort),
            think: l.think.unwrap_or(base.think),
            tier: l.tier.unwrap_or(base.tier),
            small_height: l.small_height.unwrap_or(base.small_height),
            halves: l.halves.unwrap_or(base.halves),
            show_press: l.show_press.unwrap_or(base.show_press),
            second_look: l.second_look.unwrap_or(base.second_look) && api == Api::DeepSeek,
            ahead: l.ahead.unwrap_or(base.ahead) && api == Api::DeepSeek,
            twice: l.twice.unwrap_or(base.twice) && api == Api::DeepSeek,
            plain_after_ms: if api == Api::DeepSeek { l.plain_after_ms.unwrap_or(base.plain_after_ms) } else { 0 },
            keep_tokens: l.keep_tokens.unwrap_or(base.keep_tokens),
            url: l.url.unwrap_or(base.url),
            key_env: l.key_env.unwrap_or(base.key_env),
            live: l.live.unwrap_or(base.live).trim().into(),
            transcribe: l.transcribe.unwrap_or(base.transcribe),
            price: l.price.unwrap_or(base.price),
            loose: base.loose,
        })
    }

    /// The microphone is always open, and what is said is written down by the transcription service at every pause.
    pub fn hears_all(&self) -> bool {
        self.provider.live.eq_ignore_ascii_case(DEEPSEEK)
    }

    /// Every sentence comes as a whole and is meant for us: with a key held, or typed.
    pub fn whole(&self) -> bool {
        self.provider.live.is_empty()
    }

    /// The always-on speech model, if there is to be one. It is OpenAI's, whoever the provider is.
    pub fn duplex(&self) -> Option<Live> {
        if self.hears_all() {
            return None;
        }
        let l = &self.live;
        let home = if self.provider.api == Api::OpenAi { self.provider.clone() } else { self.named(OPENAI).unwrap_or_default() };
        (!self.provider.live.is_empty()).then(|| Live {
            model: self.provider.live.clone(),
            watch: l.watch,
            decide: l.decide.clone(),
            url: l.url.clone().unwrap_or(home.url),
            key_env: l.key_env.clone().unwrap_or(home.key_env),
            apps: Default::default(),
        })
    }

    /// Who writes down what is said while the key is held. The address and the key are those of the provider from the same maker, unless others
    /// are written down.
    pub fn transcriber(&self) -> Result<Transcribe, String> {
        let name = self.provider.transcribe.trim();
        let api = Api::named(name).ok_or_else(|| format!("[provider.{}] transcribe = \"{name}\" 不支持，可用：{OPENAI}、{DEEPSEEK}", self.provider.name))?;
        let l = self.transcribe.iter().find(|(n, _)| n.trim().eq_ignore_ascii_case(name)).map(|(_, l)| l.clone()).unwrap_or_default();
        let home = if self.provider.api == api { self.provider.clone() } else { self.named(api.name())? };
        let (model, usd, streaming) = if api == Api::OpenAi { ("gpt-transcribe", 0.27, "gpt-live-transcribe") } else { ("asr", 0.058, "") };
        Ok(Transcribe {
            api,
            model: l.model.unwrap_or(model.into()),
            url: l.url.unwrap_or(home.url),
            key_env: l.key_env.unwrap_or(home.key_env),
            languages: l.languages.unwrap_or_default(),
            keywords: l.keywords.unwrap_or_default(),
            usd_per_hour: l.usd_per_hour.unwrap_or(usd),
            streaming_model: l.streaming_model.unwrap_or(streaming.into()).trim().into(),
            streaming_delay: l.streaming_delay.unwrap_or("low".into()),
            streaming_usd_per_hour: l.streaming_usd_per_hour.unwrap_or(1.02),
        })
    }

    /// What can be read, but cannot work.
    fn check(&self) -> Result<(), String> {
        let (b, live, transcriber) = (&self.provider, self.duplex(), self.transcriber()?);
        let section = format!("[provider.{}]", b.name);
        if self.hears_all() && b.api != Api::DeepSeek {
            return Err(format!("{section} live = \"{DEEPSEEK}\" 需要 DeepSeek 的模型；OpenAI 可用 \"gpt-live-1.2\"，或设为 \"\" 按住说话"));
        }
        if let Some(n) = self.transcribe.keys().find(|n| Api::named(n).is_none()) {
            return Err(format!("[transcribe.{n}] 不支持，可用：{OPENAI}、{DEEPSEEK}"));
        }
        for (place, url) in [(section.as_str(), &b.url), ("[live]", live.as_ref().map_or(&b.url, |l| &l.url)), ("[transcribe]", &transcriber.url)] {
            if !url_allowed(url) {
                return Err(format!("{place} url 须以 https:// 开头（仅 localhost、127.0.0.1、[::1] 允许 http://），当前为 \"{url}\""));
            }
        }
        if b.model.trim().is_empty() {
            return Err(format!("{section} model 不能为空"));
        }
        if b.auth == AuthMode::Chatgpt && (b.api != Api::OpenAi || b.url.trim_end_matches('/') != OPENAI_URL) {
            return Err(format!("{section} auth = \"chatgpt\" 只能用于 {OPENAI}，且 url 必须是 {OPENAI_URL}"));
        }
        for (place, key) in [(section.as_str(), &b.key_env), ("[live]", live.as_ref().map_or(&b.key_env, |l| &l.key_env)), ("[transcribe]", &transcriber.key_env)] {
            if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || key.starts_with("sk") {
                return Err(format!("{place} key_env 应为环境变量名，例如 \"{}\"，不能是 key 本身", Provider::of(b.api).key_env));
            }
        }
        if b.api == Api::DeepSeek && !b.tier.is_empty() {
            return Err(format!("{section} tier 只用于 {OPENAI}"));
        }
        if b.api == Api::OpenAi && (b.halves || b.show_press) {
            return Err(format!("{section} halves 和 show_press 只用于 {DEEPSEEK}"));
        }
        if !(12..=64).contains(&self.mouse.size) {
            return Err(format!("[mouse] size 取值范围为 12–64，当前为 {}", self.mouse.size));
        }
        if !(0.0..=3600.0).contains(&self.mouse.rest_s) {
            return Err(format!("[mouse] rest_s 取值范围为 0–3600，当前为 {}", self.mouse.rest_s));
        }
        if !(20..=120).contains(&self.mouse.stroke_ms) {
            return Err(format!("[mouse] stroke_ms 取值范围为 20–120，当前为 {}", self.mouse.stroke_ms));
        }
        if !(0.0..=3600.0).contains(&self.session.go_on_s) {
            return Err(format!("[session] go_on_s 取值范围为 0–3600，当前为 {}", self.session.go_on_s));
        }
        if !(1..=100).contains(&self.screen.jpeg_quality) {
            return Err(format!("[screen] jpeg_quality 取值范围为 1–100，当前为 {}", self.screen.jpeg_quality));
        }
        if !(1..=60).contains(&self.screen.fps) {
            return Err(format!("[screen] fps 取值范围为 1–60，当前为 {}", self.screen.fps));
        }
        if b.small_height != 0 && !(300..=1080).contains(&b.small_height) {
            return Err(format!("{section} small_height 应为 0 或 300–1080，当前为 {}", b.small_height));
        }
        for (name, v) in [("gate", self.live.gate), ("deepseek_gate", self.live.deepseek_gate), ("act_gate", self.live.act_gate)] {
            if !(0.0..=1.0).contains(&v) {
                return Err(format!("[live] {name} 取值范围为 0–1，当前为 {v}"));
            }
        }
        if self.live.ask_every_ms != 0 && !(500..=60_000).contains(&self.live.ask_every_ms) {
            return Err(format!("[live] ask_every_ms 应为 0 或 500–60000，当前为 {}", self.live.ask_every_ms));
        }
        if !(200..=10_000).contains(&self.live.pause_ms) {
            return Err(format!("[live] pause_ms 取值范围为 200–10000，当前为 {}", self.live.pause_ms));
        }
        if self.model.max_parallel == 0 {
            return Err("[model] max_parallel 至少为 1".into());
        }
        let k = &self.hotkeys;
        for (name, combo) in [("toggle", &k.toggle), ("confirm", &k.confirm)] {
            crate::keys::Combo::parse(combo).map_err(|_| format!("[hotkeys] {name} = \"{combo}\" 含有未知按键，格式如 \"ctrl+alt+shift+f9\""))?;
        }
        // no other program gets to see it, so what the executor types meanwhile does not become a shortcut
        if crate::keys::to_hold(&k.talk).is_none() {
            return Err(format!("[hotkeys] talk = \"{}\" 不可用：需为不产生输入的单个键，例如 \"f8\"、\"right_ctrl\"、\"mouse4\"", k.talk));
        }
        Ok(())
    }
}

/// Take from `more` what `own` does not say.
fn fill(own: &mut Table, more: &Table) {
    for (k, v) in more {
        match (own.get_mut(k), v) {
            (Some(Value::Table(o)), Value::Table(m)) => fill(o, m),
            (Some(_), _) => {}
            (None, _) => drop(own.insert(k.clone(), v.clone())),
        }
    }
}

/// One setting that stands on a line of its own.
struct Entry {
    line: usize,
    /// Section and key.
    path: Vec<String>,
    value: Value,
    /// It counts; otherwise there is a "# " before it.
    on: bool,
}

fn entries(text: &str) -> Vec<Entry> {
    // the names down to the first value, or to the end of a header
    fn down(mut t: Table) -> Option<(Vec<String>, Option<Value>)> {
        let mut path = vec![];
        loop {
            let (k, v) = t.into_iter().next()?;
            path.push(k);
            match v {
                Value::Table(inner) if inner.is_empty() => return Some((path, None)),
                Value::Table(inner) if inner.len() == 1 => t = inner,
                v => return Some((path, Some(v))),
            }
        }
    }
    let mut section = vec![];
    let mut all = vec![];
    for (line, l) in text.lines().enumerate() {
        let (l, on) = l.strip_prefix("# ").map_or((l, true), |l| (l, false));
        match toml::from_str(l).ok().and_then(down) {
            Some((path, None)) if on => section = path,
            Some((path, Some(value))) => all.push(Entry { line, path: [section.clone(), path].concat(), value, on }),
            _ => {}
        }
    }
    all
}

/// The user's settings after an update. `old`, `new`: the file as it was delivered then and now. A line the user never changed is not a choice of
/// theirs, and becomes what it is now; all others stay. One that is gone would keep the program from starting, so it becomes a remark in any case.
pub fn renew(own: &str, old: &str, new: &str) -> String {
    let (before, now, lines) = (entries(old), entries(new), new.lines().collect::<Vec<_>>());
    let mut text: Vec<String> = own.lines().map(String::from).collect();
    for e in entries(own).into_iter().filter(|e| e.on) {
        let to = now.iter().find(|n| n.path == e.path);
        let untouched = before.iter().any(|b| b.on && b.path == e.path && b.value == e.value);
        let gone = to.is_none() && before.iter().any(|b| b.path == e.path);
        if (untouched || gone) && !to.is_some_and(|n| n.on && n.value == e.value) {
            text[e.line] = to.map_or_else(|| format!("# {}", text[e.line]), |n| lines[n.line].into());
        }
    }
    text.join("\n") + "\n"
}

/// An update never changes how the user is used to talk, whatever the program is delivered with from then on. `own`: their file before the
/// update. `old`: as it was delivered then. `new`: their file after it.
pub fn as_they_talk(own: &str, old: &str, new: String) -> Result<String, String> {
    let (theirs, before) = (entries(own), entries(old));
    let mut text = new;
    for provider in [OPENAI, DEEPSEEK] {
        let live = |all: &[Entry]| all.iter().find(|e| e.on && e.path == ["provider", provider, "live"]).map(|e| e.value.clone());
        let Some(was) = live(&theirs).or_else(|| live(&before)) else { continue };
        if live(&entries(&text)).as_ref() != Some(&was) {
            text = with_line(&text, &format!("provider.{provider}"), "live", &was.to_string())?;
        }
    }
    Ok(text)
}

/// The settings with another value on one line, everything else as it was. `section`: such as "model" or "provider.openai". `value`: as it is
/// written in the file.
pub fn with_line(own: &str, section: &str, key: &str, value: &str) -> Result<String, String> {
    let path: Vec<&str> = section.split('.').chain([key]).collect();
    let mut text: Vec<String> = own.lines().map(String::from).collect();
    let new = format!("{key} = {value}");
    if let Some(e) = entries(own).iter().find(|e| e.on && e.path == path) {
        let old = &text[e.line];
        let remark_at = {
            let (mut quote, mut esc, mut found) = (None::<char>, false, None);
            for (i, c) in old.char_indices() {
                if let Some(q) = quote {
                    if esc {
                        esc = false;
                    } else if c == '\\' && q == '"' {
                        esc = true;
                    } else if c == q {
                        quote = None;
                    }
                } else if c == '"' || c == '\'' {
                    quote = Some(c);
                } else if c == '#' && old[..i].ends_with(' ') {
                    found = Some(i - 1);
                    break;
                }
            }
            found
        };
        let remark = remark_at.map(|i| old[i + 1..].to_string());
        let at = remark_at.map_or(0, |i| old[..i + 1].chars().count());
        text[e.line] = remark.map_or(new.clone(), |r| format!("{new:<w$}{r}", w = at.max(new.len() + 1)));
    } else if let Some(i) = text.iter().position(|l| l.split('#').next().unwrap_or("").trim() == format!("[{section}]")) {
        text.insert(i + 1, new);
    } else {
        text.extend([String::new(), format!("[{section}]"), new]);
    }
    let text = text.join("\n") + "\n";
    // written in a way that this does not understand, such as model = { ... }
    let is = |t: &str| path.iter().try_fold(Value::Table(toml::from_str(t).ok()?), |v, k| v.get(k).cloned());
    let wanted = toml::from_str::<Table>(&format!("v = {value}")).ok().and_then(|t| t.get("v").cloned());
    if wanted.is_none() || is(&text) != wanted {
        return Err(format!("无法修改 [{section}] {key}，请在设置文件中手动修改"));
    }
    Ok(text)
}

/// HTTPS is allowed for any non-empty host; cleartext HTTP is only allowed for loopback addresses (`localhost`, `127.0.0.1`, `[::1]`).
fn url_allowed(url: &str) -> bool {
    let (is_https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.chars().any(char::is_whitespace) {
        return false;
    }
    let valid_port = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n > 0);
    if is_https {
        let host = if let Some(after) = authority.strip_prefix('[') {
            let Some((h, rest)) = after.split_once(']') else { return false };
            if !rest.is_empty() && !rest.strip_prefix(':').is_some_and(valid_port) {
                return false;
            }
            h
        } else if let Some((h, p)) = authority.rsplit_once(':') {
            if !valid_port(p) {
                return false;
            }
            h
        } else {
            authority
        };
        return !host.is_empty();
    }
    if let Some(after) = authority.strip_prefix("[::1]") {
        return after.is_empty() || after.strip_prefix(':').is_some_and(valid_port);
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(p) = port && !valid_port(p) {
        return false;
    }
    host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Config, String> {
        Config::parse(text, None)?.settle(None)
    }

    /// What the file says is what counts without it: for each provider, for its listener and for whoever writes down speech.
    #[test]
    fn example_file_matches_defaults() {
        let text = include_str!("../defaults/settings.toml");
        for provider in [OPENAI, DEEPSEEK] {
            let file = Config::parse(text, Some(provider)).unwrap().settle(None).unwrap();
            let bare = read(&format!("[model]\nprovider = \"{provider}\"")).unwrap();
            let all = |c: &Config| format!("{:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}", (&c.app, &c.memory), c.provider, c.duplex(), (c.live.gate, c.live.deepseek_gate, c.live.act_gate, c.live.ask_every_ms, c.live.pause_ms, c.live.open_task, c.live.task_talk_s, c.live.task_quiet_s), c.model, c.hotkeys, c.mouse, c.screen, c.session, c.audio, (&c.budget, &c.log));
            assert_eq!(all(&file), all(&bare));
            let (mut a, b) = (file.transcriber().unwrap(), bare.transcriber().unwrap());
            if provider == OPENAI {
                assert_eq!(std::mem::take(&mut a.languages), ["zh", "en"], "a hint in the file");
            }
            assert_eq!(format!("{a:?}"), format!("{b:?}"));
        }
        assert_eq!(format!("{:?}", read("").unwrap().provider), format!("{:?}", Config::default().provider));
    }

    #[test]
    fn openai_is_asked_less_often_and_what_the_user_wrote_wins() {
        let values = |c: &Config| (c.model.quick, c.model.film, c.model.max_parallel, c.live.act_gate, c.live.ask_every_ms);
        let (often, seldom) = ((true, true, 3, 0.3, 1000), (false, true, 1, 0.6, 2000));
        let c = read("").unwrap();
        assert_eq!((values(&c), c.provider.tier.as_str(), c.live.pause_ms), (seldom, FAST, 700), "and nothing else");
        let c = read("[model]\nprovider = \"deepseek\"").unwrap();
        assert!(values(&c) == often && !c.provider.twice && c.provider.effort == "none");
        // also when it says what the others have
        let own = read("[model]\nmax_parallel = 3\n[live]\nact_gate = 0.45").unwrap();
        assert_eq!(values(&own), (false, true, 3, 0.45, 2000));
        // one that speaks the same protocol is asked in the same way, and the command line may name another
        let cheap = "[model]\nprovider = \"cheap\"\n[provider.cheap]\napi = \"openai\"\nmodel = \"m\"";
        let c = read(cheap).unwrap();
        assert_eq!((values(&c), c.provider.name.as_str()), (seldom, "cheap"));
        assert_eq!(Config::parse(cheap, Some("openai")).unwrap().settle(None).unwrap().provider.name, "openai");
        // the presets of an earlier version mean nothing any more: with either of them it is asked as it is now
        for old in ["fast", "normal"] {
            let c = read(&format!("[provider.openai]\npreset = \"{old}\"")).unwrap();
            assert_eq!((values(&c), c.provider.tier.as_str()), (seldom, FAST));
        }
    }

    /// What is different for OpenAI must not be on in the delivered file, or it would not be different; and the file says both values.
    #[test]
    fn the_delivered_file_leaves_open_what_is_different_for_openai() {
        let text = include_str!("../defaults/settings.toml");
        let (all, lines) = (entries(text), text.lines().collect::<Vec<_>>());
        let made = |text: &str| format!("{:?}", read(&with_line(text, "model", "provider", "\"deepseek\"").unwrap()).unwrap());
        let mut n = 0;
        for e in entries(FOR_OPENAI) {
            let there = all.iter().find(|a| a.path == e.path).unwrap_or_else(|| panic!("{:?} is not in the file", e.path));
            assert!(!there.on && there.value != e.value, "{:?}", e.path);
            assert!(lines[there.line].contains(&format!("openai: {}.", e.value)), "{}", lines[there.line]);
            // and without the "# " it is what the others have
            let on = text.replace(lines[there.line], &lines[there.line][2..]);
            assert_eq!(made(&on), made(text));
            n += 1;
        }
        assert!(n >= 4, "{n}");
    }

    #[test]
    fn after_an_update_only_what_the_user_changed_is_kept() {
        let old = "[model]\nprovider = \"openai\"  # which\nquick = true  # old words\nmax_parallel = 3\ngone = 1\n\n[live]\nwatch = true\ngate = 0.6\n";
        let new = "[model]\nprovider = \"openai\"  # which one\npreset = \"fast\"\n# quick = true  # new words\n# max_parallel = 3\n\n[live]\nwatch = false\ngate = 0.6\n";
        assert_eq!(renew(old, old, new), "[model]\nprovider = \"openai\"  # which\n# quick = true  # new words\n# max_parallel = 3\n# gone = 1\n\n[live]\nwatch = false\ngate = 0.6\n");
        let own = "# mine\n[model]\nprovider = \"deepseek\"\nquick = false\nmax_parallel = 3\n[live]\nwatch = true\ngate = 0.8\n";
        assert_eq!(renew(own, old, new), "# mine\n[model]\nprovider = \"deepseek\"\nquick = false\n# max_parallel = 3\n[live]\nwatch = false\ngate = 0.8\n");
        assert_eq!(renew(own, new, new), own, "nothing was delivered that is different");
        assert_eq!(renew("[model]\ngone = 7\nmine = 1\n", old, new), "[model]\n# gone = 7\nmine = 1\n", "what is not known any more keeps nobody from starting");
    }

    #[test]
    fn an_update_does_not_change_how_the_user_talks() {
        let new = include_str!("../defaults/settings.toml").replace("\r\n", "\n");
        let talks = |text: &str| [OPENAI, DEEPSEEK].map(|p| read(text).unwrap().named(p).unwrap().live);
        assert_eq!(talks(&new), ["", ""], "whoever is new holds a key");
        let old = "[provider.openai]\nmodel = \"m\"\nlive = \"gpt-live-1.2\"\n[provider.deepseek]\nlive = \"\"\n";
        // never touched, or the line is not there any more
        assert_eq!(talks(&as_they_talk(old, old, new.clone()).unwrap()), ["gpt-live-1.2", ""]);
        assert_eq!(talks(&as_they_talk("[model]\nprovider = \"openai\"\n", old, new.clone()).unwrap()), ["gpt-live-1.2", ""]);
        // and what they chose
        let own = "[provider.openai]\nlive = \"\"\n[provider.deepseek]\nlive = \"deepseek\"\n";
        assert_eq!(talks(&as_they_talk(own, old, new.clone()).unwrap()), ["", "deepseek"]);
        assert_eq!(as_they_talk(&new, &new, new.clone()).unwrap(), new);
    }

    #[test]
    fn one_line_is_changed_and_the_rest_stays() {
        let text = include_str!("../defaults/settings.toml").replace("\r\n", "\n");
        let other = with_line(&text, "provider.openai", "tier", "\"default\"").unwrap();
        assert_eq!((read(&text).unwrap().provider.tier.as_str(), read(&other).unwrap().provider.tier.as_str()), (FAST, STANDARD));
        let differs: Vec<_> = text.lines().zip(other.lines()).filter(|(a, b)| a != b).collect();
        assert_eq!((differs.len(), text.lines().count()), (1, other.lines().count()));
        assert_eq!(differs[0].0.find('#'), differs[0].1.find('#'), "the remark stays where it was");
        assert_eq!(with_line(&other, "provider.openai", "tier", "\"fast\"").unwrap(), text, "and back");
        assert_eq!(with_line("[live]\ngate = 0.5\n[model] # a\nquick = true\n", "model", "provider", "\"deepseek\"").unwrap(), "[live]\ngate = 0.5\n[model] # a\nprovider = \"deepseek\"\nquick = true\n");
        assert_eq!(with_line("", "model", "provider", "\"deepseek\"").unwrap().trim(), "[model]\nprovider = \"deepseek\"");
        assert!(with_line("model = { quick = true }\n", "model", "provider", "\"deepseek\"").is_err());
    }

    #[test]
    fn one_line_changes_the_provider_and_everything_that_goes_with_it() {
        let c = read("[model]\nprovider = \"deepseek\"").unwrap();
        assert_eq!((c.provider.name.as_str(), c.provider.model.as_str(), c.provider.at("responses").as_str()), ("deepseek", "deepseek-flash", "https://api.deepseek.com/responses"));
        let s = c.transcriber().unwrap();
        assert!(c.duplex().is_none() && s.api == Api::DeepSeek);
        let keys = [&c.provider.key_env, &s.key_env, &c.provider.url, &s.url];
        assert!(keys.iter().all(|k| !k.to_lowercase().contains("openai")), "nothing of OpenAI is needed: {keys:?}");
        // and what was written down for it counts
        let c = read("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\neffort = \"low\"\nurl = \"http://127.0.0.1:1/\"\n[provider.openai]\nmodel = \"other\"").unwrap();
        assert_eq!((c.provider.effort.as_str(), c.provider.model.as_str(), c.transcriber().unwrap().url.as_str()), ("low", "deepseek-flash", "http://127.0.0.1:1/"));
        // the two can be mixed
        let c = read("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\nlive = \"gpt-live-1.2\"\ntranscribe = \"openai\"").unwrap();
        let (l, s) = (c.duplex().unwrap(), c.transcriber().unwrap());
        assert_eq!((l.key_env.as_str(), s.key_env.as_str(), s.api, c.provider.key_env.as_str()), ("OPENAI_API_KEY", "OPENAI_API_KEY", Api::OpenAi, "DEEPSEEK_API_KEY"));
        // one address for everything of a maker
        let c = read("[provider.openai]\nlive = \"gpt-live-1.2\"\nurl = \"https://proxy/v1\"").unwrap();
        assert_eq!((c.duplex().unwrap().url.as_str(), c.transcriber().unwrap().url.as_str()), ("https://proxy/v1", "https://proxy/v1"));
        assert!(read("[provider.openai]\nlive = \"\"").unwrap().duplex().is_none());
    }

    #[test]
    fn one_language_for_everything_the_user_reads() {
        assert_eq!((read("").unwrap().app.language, read("").unwrap().lang()), (Language::Auto, Lang::Zh));
        for (name, lang) in [("zh", Lang::Zh), ("en", Lang::En)] {
            let c = read(&with_line(include_str!("../defaults/settings.toml"), "app", "language", &format!("\"{name}\"")).unwrap()).unwrap();
            assert_eq!((c.app.language.name(), c.lang(), c.lang().name()), (name, lang, name));
        }
        assert_eq!((Lang::Zh.pick("好", "ok"), Lang::En.pick("好", "ok")), ("好", "ok"));
        let e = read("[app]\nlanguage = \"fr\"").unwrap_err();
        assert!(e.contains("line 2") && e.contains("`zh`") && e.contains("`en`"), "{e}");
        assert_eq!((read("").unwrap().memory.keep_days, read("[memory]\nkeep_days = 0").unwrap().memory.keep_days), (7, 0));
    }

    #[test]
    fn deepseek_listens_with_or_without_a_key_held() {
        let with = |live: &str| read(&format!("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\nlive = \"{live}\""));
        let how = |c: Config| (c.whole(), c.hears_all(), c.duplex().map(|l| l.model));
        assert_eq!(how(read("[model]\nprovider = \"deepseek\"").unwrap()), (true, false, None), "as delivered");
        assert_eq!(how(with("").unwrap()), (true, false, None));
        for name in ["deepseek", " DeepSeek "] {
            assert_eq!(how(with(name).unwrap()), (false, true, None), "nothing of OpenAI is needed");
        }
        assert_eq!(how(with("gpt-live-1.2").unwrap()), (false, false, Some("gpt-live-1.2".into())));
        let e = read("[provider.openai]\nlive = \"deepseek\"").unwrap_err();
        assert!(e.contains("[provider.openai]") && e.contains("gpt-live-1.2"), "{e}");
    }

    #[test]
    fn a_custom_provider() {
        let luna = "[model]\nprovider = \"cheap\"\n[provider.\"cheap\"]\napi = \"openai\"\nmodel = \"gpt-6-luna\"\n";
        let c = read(luna).unwrap();
        assert_eq!((c.provider.name.as_str(), c.provider.api, c.provider.model.as_str(), c.provider.small_height), ("cheap", Api::OpenAi, "gpt-6-luna", 600));
        assert!(read(&luna.replace("api = \"openai\"\n", "")).unwrap_err().contains("api 应为"));
        assert!(read("[model]\nprovider = \"Claude\"").unwrap_err().contains("deepseek、openai"));
        assert!(read(&luna.replace("cheap", "a/b")).unwrap_err().contains("prompts/"));
    }

    #[test]
    fn only_test_runs_have_a_limit_of_their_own() {
        let b = Budget::default();
        assert_eq!((b.daily_usd, b.total_usd), (0.0, 0.0));
        assert_eq!(b.for_tests().daily_usd, 3.0);
        assert_eq!(Budget { daily_usd: 0.0, total_usd: 10.0 }.for_tests().daily_usd, 0.0, "a named limit stays as it is");
    }

    #[test]
    fn the_names_of_the_three_speeds_are_still_understood() {
        let speed = |name: &str| Config::parse(&format!("[mouse]\nspeed = {name:?}"), None).unwrap().mouse.speed;
        assert_eq!(["fast", "balanced", "slow", "deliberate"].map(speed), [Speed::Fast, Speed::Fast, Speed::Slow, Speed::Slow]);
        assert_eq!(Config::default().mouse.speed, Speed::Fast);
        // whoever never touched it gets the new line with the next version
        let now = renew("[mouse]\nspeed = \"balanced\"\n", "[mouse]\nspeed = \"balanced\"\n", include_str!("../defaults/settings.toml"));
        assert!(now.contains("speed = \"fast\""), "{now}");
    }

    #[test]
    fn conservative_request_defaults_and_opt_in_hedging() {
        let openai = read("").unwrap();
        assert_eq!(openai.model.hedge_ms, 8000);
        assert!(!openai.provider.twice && !openai.provider.ahead && !openai.provider.second_look && openai.provider.plain_after_ms == 0);

        let ds = read("[model]\nprovider = \"deepseek\"").unwrap();
        assert_eq!(ds.model.hedge_ms, 8000);
        assert!(!ds.provider.twice, "twice is disabled by default to avoid doubling token costs");
        assert!(!ds.provider.ahead, "ahead speculative fan-out is disabled by default");
        assert_eq!(ds.provider.plain_after_ms, 0, "plain_after_ms is opt-in by default");
        assert!(ds.provider.second_look, "second_look stays enabled for small-target accuracy");

        // Users can still opt in to maximum-latency-hedging mode or turn hedging completely off
        let eager = read("[model]\nprovider = \"deepseek\"\nhedge_ms = 2500\n[provider.deepseek]\ntwice = true\nahead = true\nplain_after_ms = 4000\nsecond_look = false").unwrap();
        assert_eq!((eager.model.hedge_ms, eager.provider.twice, eager.provider.ahead, eager.provider.plain_after_ms, eager.provider.second_look), (2500, true, true, 4000, false));
        let off = read("[model]\nhedge_ms = 0").unwrap();
        assert_eq!(off.model.hedge_ms, 0);
    }

    #[test]
    fn typos_are_rejected() {
        assert!(toml::from_str::<Config>("[mouse]\nspede = \"fast\"").is_err());
    }

    #[test]
    fn mistakes_name_the_file_and_the_line() {
        let path = std::env::temp_dir().join(format!("sayhand-settings-{}.toml", std::process::id()));
        let wrong = |text: &str| {
            std::fs::write(&path, text).unwrap();
            let e = format!("{:#}", Config::load(&path, None, None).unwrap_err());
            assert!(e.contains("sayhand-settings-"), "{e}");
            e
        };
        for (text, part) in [
            ("[mouse]\nspede = \"fast\"", "line 2"),
            ("[mouse]\nspeed = \"quick\"", "slow"),
            ("[modle]\nprovider = \"a\"", "modle"),
            ("[provider.openai]\nmodel = \"a\"\nmodel = \"b\"", "duplicate"),
            ("[provider.openai]\nmodel = \"\"", "model"),
            ("[provider.openai]\nauth = \"plan\"", "chatgpt"),
            ("[provider.openai]\nauth = \"chatgpt\"\nurl = \"https://proxy/v1\"", OPENAI_URL),
            ("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\nauth = \"chatgpt\"", "auth"),
            ("[provider.openai]\nurl = \"api.openai.com\"", "https://"),
            ("[provider.openai]\nkey_env = \"sk-abc\"", "key_env"),
            ("[model]\nprovider = \"deepseek\"\n[provider.deepseek]\ntier = \"fast\"", "tier"),
            ("[transcribe.other]\nmodel = \"a\"", "other"),
            ("[mouse]\nsize = 500", "12–64"),
            ("[mouse]\nstroke_ms = 5", "20–120"),
            ("[hotkeys]\ntoggle = \"ctrl+banana\"", "banana"),
        ] {
            assert!(wrong(text).contains(part), "{text}");
        }
        for key in ["a", "space", "enter", "ctrl", "esc", "ctrl+f8"] {
            assert!(wrong(&format!("[hotkeys]\ntalk = \"{key}\"")).contains("talk"), "{key}");
        }
        // whole numbers may be written where fractions are possible
        std::fs::write(&path, "\u{feff}[mouse]\r\nrest_s = 2\r\n[budget]\r\ndaily_usd = 0\r\n[hotkeys]\r\ntalk = \"pause\"").unwrap();
        assert_eq!(Config::load(&path, None, None).unwrap().mouse.rest_s, 2.0);
        assert_eq!(Config::load(&path, Some("DeepSeek"), None).unwrap().provider.name, "deepseek");
        assert_eq!(Config::load(&path, None, Some(AuthMode::Chatgpt)).unwrap().provider.auth, AuthMode::Chatgpt);
        assert!(Config::load(&path, Some("deepseek"), Some(AuthMode::Chatgpt)).is_err());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn cleartext_http_is_only_allowed_for_loopback() {
        for ok in [
            "https://api.openai.com/v1",
            "https://proxy.example.com/v1",
            "http://localhost",
            "http://localhost:8080/v1",
            "http://LOCALHOST:8080/v1",
            "http://127.0.0.1/v1",
            "http://127.0.0.1:8080/v1",
            "http://[::1]",
            "http://[::1]:8080/v1",
        ] {
            assert!(read(&format!("[provider.openai]\nurl = \"{ok}\"")).is_ok(), "should allow {ok}");
        }
        for bad in [
            "http://api.openai.com/v1",
            "http://example.com/v1",
            "http://192.168.1.10:8080/v1",
            "http://localhost.evil.com/v1",
            "http://127.0.0.1.evil.com/v1",
            "http://localhost@evil.com/v1",
            "http://[::1]evil.com/v1",
            "http://localhost:abc/v1",
            "http://localhost:99999/v1",
            "http://localhost:0/v1",
            "https://",
            "https://example.com:99999/v1",
            "https://user@example.com/v1",
            "ftp://localhost/v1",
        ] {
            assert!(read(&format!("[provider.openai]\nurl = \"{bad}\"")).is_err(), "should reject {bad}");
        }
        assert!(read("[provider.openai]\nlive = \"gpt-live-1.2\"\n[live]\nurl = \"http://example.com/v1\"").is_err());
        assert!(read("[transcribe.openai]\nurl = \"http://example.com/v1\"").is_err());
    }
}
