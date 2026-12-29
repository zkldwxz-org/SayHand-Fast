//! One long conversation with the model, over a WebSocket that stays open. Nothing of it is stored at OpenAI (`store: false`):
//! an answer can be gone on from only as long as this connection lives. Several questions can be under way at a time, each on a lane of
//! its own; the newest answer of a lane is the one that can be gone on from.
//!
//! DeepSeek has nothing like that: it remembers nothing, and there is no connection to keep. There every question is a request of its own
//! that brings along everything said before it, which is kept here. For everybody else this looks like a connection that never breaks.
use crate::auth::Auth;
use crate::config::Provider;
use crate::log::Log;
use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use bytes::Bytes;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use std::sync::atomic::Ordering;
use tokio_tungstenite::tungstenite::{self, Message, client::IntoClientRequest};

/// OpenAI answers at most sixteen questions at a time on one connection.
const LANES: usize = 16;
/// OpenAI closes a connection after an hour. A new one is opened a little earlier, when nothing is under way.
const OLD: Duration = Duration::from_secs(55 * 60);
/// After a connection could not be made, the next try comes no sooner than this.
const AGAIN: Duration = Duration::from_secs(5);
const PING: Duration = Duration::from_secs(15);
const NO_LIFE: Duration = Duration::from_secs(40);
/// So many answers can still be gone on from, where all that was said is kept here.
const KEPT: usize = 16;

/// A part of a message with this field goes along once, and is not told again with the rest of the conversation. Nobody else knows the field.
pub const ONCE: &str = "once";
/// Compact placeholder substituted for historical `input_image` parts when replaying conversation history.
const IMAGE_OMITTED: &str = "[previous image omitted]";

/// Send one request. If the strict address does not take it and the usual one does, it is the usual one from now on.
pub async fn post(http: &reqwest::Client, to: &Provider, auth: &HeaderValue, body: Bytes) -> reqwest::Result<reqwest::Response> {
    post_to(http, to.strict(), to, auth, body).await
}

async fn post_to(http: &reqwest::Client, strict: Option<String>, to: &Provider, auth: &HeaderValue, body: Bytes) -> reqwest::Result<reqwest::Response> {
    let send = |url: String| http.post(url).header(AUTHORIZATION, auth.clone()).header(CONTENT_TYPE, "application/json").body(body.clone()).send();
    let usual = to.at("responses");
    let Some(strict) = strict else { return send(usual).await };
    let r = send(strict).await?;
    // it is gone, or does not like how the functions are described; whatever else is wrong would be wrong at the other one as well
    if !matches!(r.status().as_u16(), 400 | 404 | 405 | 410 | 422 | 501) {
        return Ok(r);
    }
    let r = send(usual).await?;
    if r.status().is_success() {
        to.loose.store(true, Ordering::Relaxed);
    }
    Ok(r)
}

/// The message as the service is to get it.
pub fn as_sent(message: &mut Value) {
    for part in parts(message).into_iter().flatten().filter_map(Value::as_object_mut) {
        part.remove(ONCE);
    }
}

/// Not everything has parts: the result of a step has none. Asking for them by `[]` would add an empty field, which is turned down.
fn parts(message: &mut Value) -> Option<&mut Vec<Value>> {
    message.get_mut("content")?.as_array_mut()
}

/// Whether `parts[i]` is the current full-screen screenshot (`Screen now, ...` followed by `input_image`).
fn is_screen_image(parts: &[Value], i: usize) -> bool {
    parts.get(i).is_some_and(|p| p["type"] == "input_image")
        && i > 0
        && parts[i - 1]["type"] == "input_text"
        && parts[i - 1]["text"].as_str().is_some_and(|t| t.starts_with("Screen now,"))
}

/// Whether this message contains a full-screen `Screen now` image.
fn has_screen_image(message: &Value) -> bool {
    message.get("content").and_then(Value::as_array).is_some_and(|parts| (0..parts.len()).any(|i| is_screen_image(parts, i)))
}

/// The message as it is told again later: `ONCE` parts are dropped and historical images are replaced with a compact text placeholder.
fn as_kept(message: &mut Value) {
    if let Some(parts) = parts(message) {
        parts.retain(|p| p.get(ONCE).is_none());
        for part in parts.iter_mut() {
            if part["type"] == "input_image" {
                *part = json!({"type": "input_text", "text": IMAGE_OMITTED});
            }
        }
    }
}

/// Like `as_kept`, but retains the `Screen now` image if present (used only when a later turn deduplicates an unchanged screen).
fn as_kept_screen(message: &mut Value) -> bool {
    let Some(parts) = parts(message) else { return false };
    parts.retain(|p| p.get(ONCE).is_none());
    let mut kept_screen = false;
    for i in 0..parts.len() {
        if parts[i]["type"] == "input_image" {
            if is_screen_image(parts, i) {
                kept_screen = true;
            } else {
                parts[i] = json!({"type": "input_text", "text": IMAGE_OMITTED});
            }
        }
    }
    kept_screen
}

/// One serialized conversation item kept for stateless HTTP providers.
#[derive(Clone)]
enum Kept {
    Plain(Arc<str>),
    /// A user message with a `Screen now` image: `pruned` omits all images; `with_screen` keeps only the latest `Screen now` image
    /// so an immediately following unchanged turn can reuse it without re-encoding, and older entries drop `with_screen` in `keep()`.
    WithScreen { with_screen: Option<Arc<str>>, pruned: Arc<str> },
}

impl Kept {
    /// Consumes `item` without an extra clone of large base64 images.
    fn from_item(mut item: Value) -> Self {
        if has_screen_image(&item) && as_kept_screen(&mut item) {
            let with_screen: Arc<str> = item.to_string().into();
            if let Some(parts) = parts(&mut item) {
                for part in parts.iter_mut() {
                    if part["type"] == "input_image" {
                        *part = json!({"type": "input_text", "text": IMAGE_OMITTED});
                    }
                }
            }
            let pruned: Arc<str> = item.to_string().into();
            return Self::WithScreen { with_screen: Some(with_screen), pruned };
        }
        as_kept(&mut item);
        Self::Plain(item.to_string().into())
    }

    fn pruned(&self) -> Arc<str> {
        match self {
            Self::Plain(s) | Self::WithScreen { pruned: s, .. } => s.clone(),
        }
    }

    fn with_screen(&self) -> Arc<str> {
        match self {
            Self::Plain(s) => s.clone(),
            Self::WithScreen { with_screen, pruned } => with_screen.clone().unwrap_or_else(|| pruned.clone()),
        }
    }

    fn has_live_screen(&self) -> bool {
        matches!(self, Self::WithScreen { with_screen: Some(_), .. })
    }

    fn drop_screen(&mut self) {
        if let Self::WithScreen { with_screen, .. } = self {
            *with_screen = None;
        }
    }
}

#[derive(Default)]
struct State {
    /// Counts the connections: what was said on an earlier one is gone.
    number: u64,
    out: Option<mpsc::UnboundedSender<String>>,
    born: Option<Instant>,
    opening: bool,
    failed: Option<Instant>,
    /// Questions whose answers are not complete yet.
    lanes: HashMap<String, mpsc::UnboundedSender<Value>>,
    /// The lane to try first: each in turn, so that what was said last on one of them stays there for a while.
    turn: usize,
    /// What was said up to each of the last answers and with it, where the other side does not remember it: every piece as it is sent.
    /// Conversations that share a beginning share the pieces, for the pictures in them are large.
    told: VecDeque<(String, Vec<Kept>)>,
    /// Frame fingerprints associated with recent response IDs on the current connection, for frame deduplication.
    frames: VecDeque<(String, u64)>,
}

#[derive(Clone)]
pub struct Line {
    url: String,
    auth: Auth,
    log: Log,
    /// Set for a service that remembers nothing.
    http: Option<(reqwest::Client, Provider)>,
    state: Arc<Mutex<State>>,
}

/// The answer to one question, piece by piece.
pub struct Answer {
    pub lane: String,
    pub events: mpsc::UnboundedReceiver<Value>,
}

/// Nothing more comes on this lane after that.
fn last(kind: &str) -> bool {
    matches!(kind, "response.completed" | "response.incomplete" | "response.failed" | "error")
}

impl Line {
    /// `url`: the address for ordinary requests.
    pub fn new(url: &str, auth: Auth, log: Log) -> Self {
        Self { url: url.replacen("http", "ws", 1), auth, log, http: None, state: Arc::default() }
    }

    /// For a service that remembers nothing.
    pub fn telling_all(to: Provider, auth: Auth, log: Log, http: reqwest::Client) -> Self {
        Self { url: String::new(), auth, log, http: Some((http, to)), state: Arc::default() }
    }

    /// The number of the connection, if there is one that can be used now.
    pub fn number(&self) -> Option<u64> {
        let mut s = self.state.lock().unwrap();
        if self.http.is_some() {
            return Some(s.number);
        }
        if s.lanes.is_empty() && s.born.is_some_and(|b| b.elapsed() > OLD) {
            (s.out, s.born) = (None, None);
        }
        s.out.as_ref().map(|_| s.number)
    }

    /// Connect in the background, unless that is done or being done.
    pub fn open(&self) {
        if self.http.is_some() {
            return;
        }
        {
            let mut s = self.state.lock().unwrap();
            if s.out.is_some() || s.opening || s.failed.is_some_and(|t| t.elapsed() < AGAIN) {
                return;
            }
            s.opening = true;
        }
        let me = self.clone();
        tokio::spawn(async move {
            let t0 = Instant::now();
            if let Err(e) = me.serve(t0).await {
                me.log.ev("line_down", json!({"error": me.auth.redact(&format!("{e:#}")), "after_s": t0.elapsed().as_secs()}));
            }
        });
    }

    async fn serve(&self, t0: Instant) -> Result<()> {
        let connect = async {
            let (mut req, auth) = (self.url.as_str().into_client_request()?, self.auth.header().await?);
            req.headers_mut().insert(AUTHORIZATION, auth.clone());
            let c = tokio::time::timeout(Duration::from_secs(10), tokio_tungstenite::connect_async(req)).await.context("连接超时")?;
            if let (Err(tungstenite::Error::Http(r)), Some(p)) = (&c, self.auth.plan())
                && r.status() == 401
            {
                p.renew_refused(&auth).await?;
            }
            anyhow::Ok(c?.0)
        };
        let ws = connect.await;
        let (out, mut to_send) = mpsc::unbounded_channel::<String>();
        let number = {
            let mut s = self.state.lock().unwrap();
            s.opening = false;
            if ws.is_err() {
                s.failed = Some(Instant::now());
            } else {
                s.number += 1;
                (s.out, s.born, s.failed) = (Some(out), Some(Instant::now()), None);
                s.lanes.clear();
                s.frames.clear();
            }
            s.number
        };
        let (mut write, mut read) = ws?.split();
        self.log.ev("line_up", json!({"ms": t0.elapsed().as_millis() as u64, "number": number}));
        let writing = tokio::spawn(async move {
            let mut ping = tokio::time::interval(PING);
            loop {
                let m = tokio::select! {
                    t = to_send.recv() => match t {
                        Some(t) => Message::text(t),
                        None => break drop(write.close().await),
                    },
                    _ = ping.tick() => Message::Ping(Default::default()),
                };
                if write.send(m).await.is_err() {
                    break;
                }
            }
        });
        let r = loop {
            let m = match tokio::time::timeout(NO_LIFE, read.next()).await {
                Err(_) => break Err(anyhow::anyhow!("连接无响应")),
                Ok(None) => break Ok(()),
                Ok(Some(Err(e))) => break Err(e.into()),
                Ok(Some(Ok(m))) => m,
            };
            match m {
                Message::Text(t) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&t) {
                        self.pass_on(v);
                    }
                }
                Message::Close(c) => break c.map_or(Ok(()), |c| Err(anyhow::anyhow!("{} {}", c.code, c.reason))),
                _ => {}
            }
        };
        writing.abort();
        self.drop_line(number);
        r
    }

    /// Give this connection up. The next one gets another number.
    pub fn cut(&self) {
        let number = self.state.lock().unwrap().number;
        self.drop_line(number);
    }

    /// Whoever still waits for an answer on this connection finds the end of it.
    fn drop_line(&self, number: u64) {
        let mut s = self.state.lock().unwrap();
        if s.number == number {
            (s.out, s.born) = (None, None);
            s.lanes.clear();
            s.frames.clear();
            if self.http.is_some() {
                s.number += 1;
                s.told.clear();
            }
        }
    }

    fn pass_on(&self, v: Value) {
        let (kind, mut s) = (v["type"].as_str().unwrap_or("").to_string(), self.state.lock().unwrap());
        // an error may come without a name; it can only be about the one question there is, or about all of them
        let lanes: Vec<String> = match v["stream_id"].as_str() {
            Some(l) => vec![l.into()],
            None => s.lanes.keys().cloned().collect(),
        };
        for l in lanes {
            if let Some(tx) = s.lanes.get(&l) {
                let _ = tx.send(v.clone());
            }
            if last(&kind) {
                s.lanes.remove(&l);
            }
        }
    }

    /// Remember the fingerprint of the full-screen frame associated with `response` on connection `number`.
    pub fn remember_frame(&self, number: u64, response: &str, fingerprint: u64) {
        let mut s = self.state.lock().unwrap();
        if s.number != number {
            return;
        }
        if let Some((_, fp)) = s.frames.iter_mut().find(|(id, _)| id == response) {
            *fp = fingerprint;
            return;
        }
        s.frames.push_back((response.into(), fingerprint));
        if s.frames.len() > KEPT {
            s.frames.pop_front();
        }
    }

    /// Whether `response` on connection `number` already showed the screen with this fingerprint.
    pub fn frame_matches(&self, number: u64, response: &str, fingerprint: u64) -> bool {
        let s = self.state.lock().unwrap();
        s.number == number && s.frames.iter().any(|(id, fp)| id == response && *fp == fingerprint)
    }

    /// One request with all that was said before it.
    fn tell_all(&self, (http, to): &(reqwest::Client, Provider), number: u64, mut body: Value) -> Result<Answer> {
        let (tx, events) = mpsc::unbounded_channel();
        let b = body.as_object_mut().context("请求格式错误")?;
        let (from, new) = (b.remove("previous_response_id"), b.remove("input"));
        let (mut said, lane) = {
            let mut s = self.state.lock().unwrap();
            if s.number != number {
                bail!("之前的对话已失效");
            }
            s.turn += 1;
            let before = match from.as_ref().and_then(Value::as_str) {
                Some(id) => s.told.iter().find(|t| t.0 == id).context("之前的对话已失效")?.1.clone(),
                None => vec![],
            };
            (before, format!("lane-{}", s.turn))
        };
        let new_items = match new {
            Some(Value::Array(v)) => v,
            _ => vec![],
        };
        let new_has_screen = new_items.iter().any(has_screen_image);
        let keep_screen_at = (!new_has_screen).then(|| said.iter().rposition(Kept::has_live_screen)).flatten();
        let history = said.iter().enumerate().map(|(i, k)| if Some(i) == keep_screen_at { k.with_screen() } else { k.pruned() });
        let mut sent = Vec::with_capacity(new_items.len());
        let mut kept_new = Vec::with_capacity(new_items.len());
        for mut item in new_items {
            // Only clone items that carry images and are needed for `as_kept`; plain items can be serialized cleanly.
            let kept = Kept::from_item(item.clone());
            as_sent(&mut item);
            sent.push(Arc::<str>::from(item.to_string()));
            kept_new.push(kept);
        }
        // the pictures are put into the request as they are, not read and written again each time
        let rest = body.to_string();
        let whole = history.chain(sent).collect::<Vec<_>>().join(",");
        let whole = format!("{{\"input\":[{whole}],{}", &rest[1..]);
        if let Some(last_new_screen) = kept_new.iter().rposition(Kept::has_live_screen) {
            said.iter_mut().for_each(Kept::drop_screen);
            for (i, k) in kept_new.iter_mut().enumerate() {
                if i != last_new_screen {
                    k.drop_screen();
                }
            }
        }
        said.extend(kept_new);
        let (http, to, me) = (http.clone(), to.clone(), self.clone());
        tokio::spawn(async move {
            const MAX_SSE_BUF: usize = 16 << 20;
            let went = async {
                let r = post(&http, &to, &me.auth.header().await?, whole.into()).await?;
                if !r.status().is_success() {
                    bail!("HTTP {}: {}", r.status(), r.text().await.unwrap_or_default().chars().take(300).collect::<String>());
                }
                let (mut buf, mut pos, mut stream) = (vec![], 0usize, r.bytes_stream());
                while let Some(chunk) = stream.next().await {
                    let chunk = chunk?;
                    if buf.len() - pos + chunk.len() > MAX_SSE_BUF {
                        bail!("SSE 响应过大");
                    }
                    buf.extend_from_slice(&chunk);
                    while let Some(rel) = buf[pos..].iter().position(|&c| c == b'\n') {
                        let end = pos + rel;
                        let line = &buf[pos..=end];
                        pos = end + 1;
                        let Some(Ok(v)) = line.strip_prefix(b"data: ").map(serde_json::from_slice::<Value>) else { continue };
                        if v["type"] == "response.completed" {
                            me.keep(number, &v["response"], std::mem::take(&mut said));
                        }
                        // nobody waits for it any more: that also ends the request
                        if tx.send(v).is_err() {
                            return Ok(());
                        }
                    }
                    if pos > 0 && (pos > 4096 || pos == buf.len()) {
                        buf.drain(..pos);
                        pos = 0;
                    }
                }
                anyhow::Ok(())
            };
            if let Err(e) = went.await {
                let _ = tx.send(json!({"type": "error", "message": me.auth.redact(&format!("{e:#}"))}));
            }
        });
        Ok(Answer { lane, events })
    }

    /// This answer can be gone on from. All of it belongs to the conversation: DeepSeek turns down a request without the thoughts that
    /// led to an earlier step.
    fn keep(&self, number: u64, answer: &Value, mut said: Vec<Kept>) {
        let Some(id) = answer["id"].as_str() else { return };
        let keep_at = said.iter().rposition(Kept::has_live_screen);
        for (i, k) in said.iter_mut().enumerate() {
            if Some(i) != keep_at {
                k.drop_screen();
            }
        }
        said.extend(answer["output"].as_array().into_iter().flatten().map(|i| Kept::Plain(i.to_string().into())));
        let mut s = self.state.lock().unwrap();
        if s.number == number {
            s.told.push_back((id.into(), said));
            if s.told.len() > KEPT {
                s.told.pop_front();
            }
        }
    }

    /// Ask on the connection with this number. `not`: the lane of the answer it goes on from, which other questions may still need.
    pub fn ask(&self, number: u64, mut body: Value, not: Option<&str>) -> Result<Answer> {
        if let Some(http) = &self.http {
            return self.tell_all(http, number, body);
        }
        let mut s = self.state.lock().unwrap();
        let out = s.out.clone().filter(|_| s.number == number).context("长连接已断开")?;
        let mut lanes = (s.turn..s.turn + LANES).map(|i| (i, format!("lane-{}", i % LANES)));
        let Some((i, lane)) = lanes.find(|(_, l)| !s.lanes.contains_key(l) && not != Some(l)) else {
            bail!("并发请求过多");
        };
        s.turn = (i + 1) % LANES;
        let (tx, events) = mpsc::unbounded_channel();
        s.lanes.insert(lane.clone(), tx);
        drop(s);
        let b = body.as_object_mut().context("请求格式错误")?;
        b.insert("type".into(), json!("response.create"));
        b.insert("stream_id".into(), json!(lane));
        b.remove("stream");
        // the other side keeps the conversation itself and does not know the field
        b.get_mut("input").and_then(Value::as_array_mut).into_iter().flatten().for_each(as_sent);
        out.send(body.to_string()).ok().context("长连接已断开")?;
        Ok(Answer { lane, events })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Answers every question that comes over a WebSocket by what `reply` says: events, each some milliseconds after the one before.
    /// The lane is added to them. None: the connection breaks.
    pub async fn stand_in(reply: impl Fn(&Value) -> Option<Vec<(u64, Value)>> + Send + Sync + 'static) -> (String, mpsc::UnboundedReceiver<Value>) {
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        let ((tx, rx), reply) = (mpsc::unbounded_channel(), Arc::new(reply));
        tokio::spawn(async move {
            while let Ok((s, _)) = server.accept().await {
                let (tx, reply) = (tx.clone(), reply.clone());
                tokio::spawn(async move {
                    let Ok(ws) = tokio_tungstenite::accept_async(s).await else { return };
                    let (mut write, mut read) = ws.split();
                    let (back, mut out) = mpsc::unbounded_channel::<Option<String>>();
                    tokio::spawn(async move {
                        while let Some(Some(t)) = out.recv().await {
                            if write.send(Message::text(t)).await.is_err() {
                                break;
                            }
                        }
                        let _ = write.close().await;
                    });
                    while let Some(Ok(m)) = read.next().await {
                        let Message::Text(t) = m else { continue };
                        let q: Value = serde_json::from_str(&t).unwrap();
                        let (lane, events, back) = (q["stream_id"].clone(), reply(&q), back.clone());
                        let _ = tx.send(q);
                        tokio::spawn(async move {
                            let Some(events) = events else { return drop(back.send(None)) };
                            for (ms, mut e) in events {
                                tokio::time::sleep(Duration::from_millis(ms)).await;
                                e["stream_id"] = lane.clone();
                                let _ = back.send(Some(e.to_string()));
                            }
                        });
                    }
                });
            }
        });
        (url, rx)
    }

    pub async fn connected(l: &Line) -> u64 {
        l.open();
        for _ in 0..200 {
            if let Some(n) = l.number() {
                return n;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no connection");
    }

    /// Answers one request after another with these statuses, and counts them.
    async fn answering(statuses: Vec<u16>) -> (String, Arc<Mutex<Vec<u16>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (url, left) = (format!("http://{}", server.local_addr().unwrap()), Arc::new(Mutex::new(statuses)));
        let mine = left.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = server.accept().await {
                let mut b = vec![];
                while !b.ends_with(b"{}") && s.read_buf(&mut b).await.unwrap_or(0) > 0 {}
                let status = mine.lock().unwrap().remove(0);
                let _ = s.write_all(format!("HTTP/1.1 {status} X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").as_bytes()).await;
            }
        });
        (url, left)
    }

    #[tokio::test]
    async fn the_usual_address_is_there_when_the_strict_one_is_not() {
        use crate::config::{Api, DEEPSEEK};
        let dir = std::env::temp_dir().join(format!("sayhand-strict-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let provider = |text: &str| {
            std::fs::write(dir.join("s.toml"), text).unwrap();
            crate::config::Config::load(&dir.join("s.toml"), Some(DEEPSEEK), None).unwrap().provider
        };
        let p = provider("");
        assert_eq!((p.api, p.strict().as_deref(), p.at("models").as_str()), (Api::DeepSeek, Some("https://api.deepseek.com/beta/responses"), "https://api.deepseek.com/models"));
        assert_eq!(provider("[provider.deepseek]\nurl = \"https://example.com/v1\"").strict(), None, "somebody else's address is taken as it is");
        std::fs::remove_dir_all(&dir).unwrap();
        // strict, usual, what comes back, and whether it is the usual one from then on
        for (strict, usual, back, loose) in [(200, 500, 200, false), (429, 200, 429, false), (404, 200, 200, true), (400, 400, 400, false)] {
            let ((a, _), (b, left)) = (answering(vec![strict]).await, answering(vec![usual]).await);
            let to = Provider { url: b, loose: Arc::default(), ..p.clone() };
            let r = post_to(&crate::vision::client().unwrap(), Some(a), &to, &HeaderValue::from_static("x"), Bytes::from_static(b"{}")).await.unwrap();
            assert_eq!((r.status().as_u16(), to.loose.load(Ordering::Relaxed)), (back, loose), "{strict} {usual}");
            assert_eq!(left.lock().unwrap().is_empty(), matches!(strict, 400 | 404));
        }
        p.loose.store(true, Ordering::Relaxed);
        assert_eq!(p.clone().strict(), None, "for all that belongs to this run");
    }

    #[test]
    fn what_has_no_parts_stays_as_it_is() {
        let result = json!({"type": "function_call_output", "call_id": "c", "output": "done"});
        for f in [as_sent, as_kept] {
            let mut r = result.clone();
            f(&mut r);
            assert_eq!(r, result);
        }
    }

    #[tokio::test]
    async fn our_own_marks_do_not_go_out_on_the_line() {
        let dir = std::env::temp_dir().join(format!("sayhand-marks-{}", std::process::id()));
        let (url, mut got) = stand_in(|_| Some(vec![(0, json!({"type": "response.completed"}))])).await;
        let l = Line::new(&url, Auth::Key(crate::key::Key::fake("test")), Log::open(&dir, true).unwrap());
        let n = connected(&l).await;
        let mut part = json!({"type": "input_text", "text": "a part"});
        part[ONCE] = json!(true);
        l.ask(n, json!({"input": [{"type": "function_call_output", "call_id": "c", "output": "done"}, {"role": "user", "content": [part, {"type": "input_text", "text": "all"}]}]}), None).unwrap();
        let q = got.recv().await.unwrap();
        let result = json!({"type": "function_call_output", "call_id": "c", "output": "done"});
        let sent = json!([result, {"role": "user", "content": [{"type": "input_text", "text": "a part"}, {"type": "input_text", "text": "all"}]}]);
        assert_eq!(q["input"], sent, "all of it is sent, without the mark and with nothing added");
        let mut kept = result.clone();
        as_kept(&mut kept);
        assert_eq!(kept, result);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn kept_messages_prune_historical_images_and_preserve_text() {
        let mut once_img = json!({"type": "input_image", "image_url": "data:image/jpeg;base64,ONCE", "detail": "high"});
        once_img[ONCE] = json!(true);
        let mut once_text = json!({"type": "input_text", "text": "The place of your last press"});
        once_text[ONCE] = json!(true);
        let msg = json!({
            "role": "user",
            "content": [
                {"type": "input_text", "text": "点一下保存"},
                {"type": "input_text", "text": "Earlier screen 1, only to look at:"},
                {"type": "input_image", "image_url": "data:image/jpeg;base64,BACK", "detail": "low"},
                {"type": "input_text", "text": "The part of the screen you wanted to see, enlarged."},
                {"type": "input_image", "image_url": "data:image/jpeg;base64,ZOOM", "detail": "high"},
                once_text,
                once_img,
                {"type": "input_text", "text": "Screen now, 1722x966 pixels:"},
                {"type": "input_image", "image_url": "data:image/jpeg;base64,NOW", "detail": "high"},
            ]
        });

        let mut pruned = msg.clone();
        as_kept(&mut pruned);
        let parts = pruned["content"].as_array().unwrap();
        assert!(!parts.iter().any(|p| p["type"] == "input_image"), "all historical images should be pruned");
        assert!(!pruned.to_string().contains("base64,"), "no base64 payload should remain");
        assert!(!pruned.to_string().contains("last press"), "ONCE parts should be stripped");
        assert!(parts.iter().any(|p| p["text"] == "点一下保存"), "user text history stays intact");
        assert_eq!(parts.iter().filter(|p| p["text"] == IMAGE_OMITTED).count(), 3, "back, zoom, and screen images replaced by compact placeholders");

        let kept = Kept::from_item(msg);
        let with_screen: Value = serde_json::from_str(&kept.with_screen()).unwrap();
        let ws_parts = with_screen["content"].as_array().unwrap();
        let imgs: Vec<&str> = ws_parts.iter().filter(|p| p["type"] == "input_image").filter_map(|p| p["image_url"].as_str()).collect();
        assert_eq!(imgs, ["data:image/jpeg;base64,NOW"], "with_screen retains only the full-screen image and prunes back/zoom/once");
        assert_eq!(ws_parts.iter().filter(|p| p["text"] == IMAGE_OMITTED).count(), 2);
    }

    #[tokio::test]
    async fn telling_all_prunes_stale_images_across_turns_and_tracks_frame_fingerprints() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        let (tx, mut got) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(async move {
            let mut turn = 0usize;
            while let Ok((mut s, _)) = server.accept().await {
                turn += 1;
                let tx = tx.clone();
                let id = format!("r{turn}");
                tokio::spawn(async move {
                    let mut b = vec![];
                    let body = loop {
                        if s.read_buf(&mut b).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let Some(at) = b.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
                        let head = String::from_utf8_lossy(&b[..at]);
                        let len = head.to_lowercase().split("content-length:").nth(1).and_then(|l| l.lines().next()?.trim().parse().ok()).unwrap_or(0);
                        if b.len() >= at + 4 + len {
                            break serde_json::from_slice::<Value>(&b[at + 4..]).unwrap();
                        }
                    };
                    let _ = tx.send(body);
                    let ev = format!("data: {}\n\n", json!({"type": "response.completed", "response": {"id": id, "output": [{"type": "reasoning", "text": "ok"}]}}));
                    let _ = s.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{ev}", ev.len()).as_bytes()).await;
                });
            }
        });

        let dir = std::env::temp_dir().join(format!("sayhand-prune-{}", std::process::id()));
        let provider = Provider { api: crate::config::Api::DeepSeek, url, ..Provider::default() };
        let line = Line::telling_all(provider, Auth::Key(crate::key::Key::fake("test")), Log::open(&dir, true).unwrap(), crate::vision::client().unwrap());
        let conn = line.number().unwrap();
        let count_images = |v: &Value| v["input"].as_array().unwrap().iter().filter_map(|i| i["content"].as_array()).flatten().filter(|p| p["type"] == "input_image").count();
        let drain = |mut a: Answer| async move {
            while let Some(e) = a.events.recv().await {
                if e["type"] == "response.completed" {
                    return e["response"]["id"].as_str().unwrap().to_string();
                }
            }
            panic!("no completed event");
        };

        // Turn 1: full screen + zoom
        let r1 = drain(line.ask(conn, json!({"input": [{"role": "user", "content": [
            {"type": "input_text", "text": "第一步"},
            {"type": "input_text", "text": "The part of the screen you wanted to see, enlarged."},
            {"type": "input_image", "image_url": "data:image/jpeg;base64,Z1", "detail": "high"},
            {"type": "input_text", "text": "Screen now, 1722x966 pixels:"},
            {"type": "input_image", "image_url": "data:image/jpeg;base64,S1", "detail": "high"}
        ]}]}), None).unwrap()).await;
        line.remember_frame(conn, &r1, 42);
        assert!(line.frame_matches(conn, &r1, 42) && !line.frame_matches(conn, &r1, 99));
        let q1 = got.recv().await.unwrap();
        assert_eq!(count_images(&q1), 2);

        // Turn 2: new screen arrives -> Turn 1's zoom and screen images are both pruned, text remains
        let r2 = drain(line.ask(conn, json!({"previous_response_id": r1, "input": [{"role": "user", "content": [
            {"type": "input_text", "text": "第二步"},
            {"type": "input_text", "text": "Screen now, 1722x966 pixels:"},
            {"type": "input_image", "image_url": "data:image/jpeg;base64,S2", "detail": "high"}
        ]}]}), None).unwrap()).await;
        let q2 = got.recv().await.unwrap();
        assert_eq!(count_images(&q2), 1, "only Turn 2 screen image should be sent");
        assert!(q2.to_string().contains("第一步") && q2.to_string().contains(IMAGE_OMITTED));
        assert!(!q2.to_string().contains("base64,S1") && !q2.to_string().contains("base64,Z1"));

        // Turn 3: unchanged screen (no new Screen now image) -> keeps only Turn 2's screen image, still omits Turn 1
        let _r3 = drain(line.ask(conn, json!({"previous_response_id": r2, "input": [{"role": "user", "content": [
            {"type": "input_text", "text": "第三步"},
            {"type": "input_text", "text": "Screen now, 1722x966 pixels: unchanged since the last screenshot."}
        ]}]}), None).unwrap()).await;
        let q3 = got.recv().await.unwrap();
        assert_eq!(count_images(&q3), 1, "unchanged turn retains the single most recent screen image");
        assert!(q3.to_string().contains("base64,S2") && !q3.to_string().contains("base64,S1"));

        // Cutting the line clears tracked frame fingerprints
        line.cut();
        assert!(!line.frame_matches(conn, &r1, 42));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn several_questions_at_a_time_each_get_their_own_answer() {
        let dir = std::env::temp_dir().join(format!("sayhand-line-{}", std::process::id()));
        let (url, mut got) = stand_in(|q| {
            let n = q["input"].as_u64().unwrap();
            (n < 9).then(|| vec![(80 / n, json!({"type": "response.created", "n": n})), (20, json!({"type": "response.completed", "n": n}))])
        })
        .await;
        let l = Line::new(&url, Auth::Key(crate::key::Key::fake("test")), Log::open(&dir, true).unwrap());
        assert!(l.number().is_none() && l.ask(1, json!({}), None).is_err(), "nothing without a connection");
        let n = connected(&l).await;
        let ask = |v: u64, not: Option<&str>| l.ask(n, json!({"input": v, "stream": true}), not).unwrap();
        let (mut a, mut b) = (ask(1, None), ask(4, Some("lane-1")));
        assert_eq!((a.lane.as_str(), b.lane.as_str()), ("lane-0", "lane-2"), "the lane that is still needed is left alone");
        for (x, n) in [(&mut b, 4), (&mut a, 1)] {
            for kind in ["response.created", "response.completed"] {
                let e = x.events.recv().await.unwrap();
                assert_eq!((e["type"].as_str(), e["n"].as_u64()), (Some(kind), Some(n)));
            }
            assert!(x.events.recv().await.is_none(), "that was all");
        }
        let q = got.recv().await.unwrap();
        assert_eq!((q["type"].as_str(), q.get("stream")), (Some("response.create"), None));
        // the connection breaks: whoever waits is told, and a new one gets another number
        let mut c = ask(9, None);
        assert!(c.events.recv().await.is_none() && l.number().is_none());
        assert!(connected(&l).await > n && l.ask(n, json!({}), None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
