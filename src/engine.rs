//! The work behind the window: a queue of dropped files, each read, filed by
//! the AI, copied into the library and recorded; plus thumbnails and page
//! pictures made in the background so the window never waits on a network drive.

use anyhow::{anyhow, bail, Context, Result};
use eframe::egui;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::runtime::Handle;

use crate::ai::{self, Ai};
use crate::cloud::{Cloud, Provider};
use crate::config::{self, Config};
use crate::db::Db;
use crate::extract;
use crate::helper;
use crate::model::{Classified, Doc, Rule};
use flatterscan::PageBox;

pub enum Job {
    /// A file to add; `true` = always move it (inbox files, combined scans).
    Add(PathBuf, bool),
    /// Pictures to put together as one PDF document.
    Combine(Vec<PathBuf>),
    /// Scanned pages waiting in this folder, to file as one PDF.
    Scan(PathBuf),
    Rerun(i64),
}

/// A job as remembered between runs, so files that were waiting aren't forgotten.
#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]
enum Waiting {
    Add(PathBuf, bool),
    Combine(Vec<PathBuf>),
}

impl Waiting {
    fn of(j: &Job) -> Option<Self> {
        match j {
            Job::Add(p, m) => Some(Self::Add(p.clone(), *m)),
            Job::Combine(p) => Some(Self::Combine(p.clone())),
            _ => None,
        }
    }
}

/// The database backup kept in the library folder, next to the documents.
/// (Named apart, so a Mac and a PC with the same library folder don't overwrite each other's.)
pub const BACKUP_NAME: &str = if cfg!(windows) { "DocBox database backup (Windows).db" } else { "DocBox database backup.db" };

/// A brief message at the bottom: what happened. It goes away by itself;
/// clicking it opens the document, if there is one.
#[derive(Clone, Debug)]
pub struct Notice {
    pub text: String,
    pub doc: Option<i64>,
    pub error: bool,
    /// When it was first on screen with DocBox in front.
    pub seen: Option<std::time::Instant>,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    /// What the worker is doing now ("" = idle).
    pub working: String,
    /// Files waiting behind it.
    pub waiting: usize,
    pub notices: Vec<Notice>,
    /// The AI in use, or why there's none.
    pub ai: String,
    pub library_missing: bool,
    /// Asking the Mac to connect the library's network share.
    pub connecting: bool,
    /// macOS is getting text recognition ready (a minute, after an update).
    pub warming: bool,
    /// Nothing is moving: the work is waiting for the library or the AI.
    pub stalled: bool,
    /// The AI can't be used right now.
    pub ai_missing: bool,
}

/// A picture made in the background, for the window to turn into a texture.
pub struct Picture {
    pub key: String,
    pub image: Option<egui::ColorImage>,
}

pub struct Engine {
    pub cfg: RwLock<Config>,
    db: Mutex<Db>,
    queue: Mutex<VecDeque<Job>>,
    pub status: Mutex<Status>,
    /// Goes up whenever documents change, so the window reloads its list.
    pub generation: AtomicU64,
    wake: tokio::sync::Notify,
    pub rt: Handle,
    pub ctx: Mutex<Option<egui::Context>>,
    pub pictures: Mutex<Vec<Picture>>,
    /// Files queued or being added (so the inbox doesn't queue a file twice).
    queued: Mutex<std::collections::HashSet<PathBuf>>,
    /// Something changed since the last backup.
    dirty: std::sync::atomic::AtomicBool,
    /// The Mac has been asked to connect the share since it went missing (it's asked once; more could mean pop-ups).
    mac_asked: std::sync::atomic::AtomicBool,
    /// Seeing whether the server answers.
    checking: std::sync::atomic::AtomicBool,
    /// The AI answered at this time.
    ai_seen: Mutex<Option<std::time::Instant>>,
    /// What's waiting, also kept in waiting.json (only by the app itself, not the command line).
    waiting: Mutex<Option<Vec<Waiting>>>,
}

pub fn hash_file(path: &Path) -> Result<(String, i64)> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let n = std::io::copy(&mut f, &mut h)?;
    Ok((format!("{:x}", h.finalize()), n as i64))
}

/// A free name in `dir` for `name`: "Bill.pdf", then "Bill (2).pdf"...
pub fn free_name(dir: &Path, name: &str) -> PathBuf {
    let clean: String = name.chars().map(|c| if matches!(c, '/' | ':' | '\\' | '*' | '?' | '"' | '<' | '>' | '|') { '-' } else { c }).collect();
    let p = Path::new(&clean);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("document").to_string();
    let ext = p.extension().and_then(|s| s.to_str()).map(|e| format!(".{e}")).unwrap_or_default();
    let mut cand = dir.join(&clean);
    let mut n = 2;
    while cand.exists() {
        cand = dir.join(format!("{stem} ({n}){ext}"));
        n += 1;
    }
    cand
}

/// Is this AI error about the one document (refused, too much for it, no
/// answer), rather than the AI itself?
fn about_the_document(e: &str) -> bool {
    ["declined", "cut off", "no answer", "no reply", "400"].iter().any(|w| e.contains(w))
}

/// A title from the file name.
pub fn title_from_file(name: &str) -> String {
    let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let words = stem.replace(['_', '-', '.'], " ");
    ai::title_case(words.trim())
}

impl Engine {
    pub fn new(cfg: Config, db: Db, rt: Handle) -> Arc<Self> {
        Arc::new(Self {
            cfg: RwLock::new(cfg),
            db: Mutex::new(db),
            queue: Mutex::new(VecDeque::new()),
            status: Mutex::new(Status::default()),
            generation: AtomicU64::new(1),
            wake: tokio::sync::Notify::new(),
            rt,
            ctx: Mutex::new(None),
            pictures: Mutex::new(vec![]),
            queued: Mutex::new(Default::default()),
            dirty: std::sync::atomic::AtomicBool::new(false),
            mac_asked: std::sync::atomic::AtomicBool::new(false),
            checking: std::sync::atomic::AtomicBool::new(false),
            ai_seen: Mutex::new(None),
            waiting: Mutex::new(None),
        })
    }

    pub fn cfg(&self) -> Config {
        self.cfg.read().unwrap().clone()
    }

    pub fn db<T>(&self, f: impl FnOnce(&Db) -> Result<T>) -> Result<T> {
        f(&self.db.lock().unwrap())
    }

    pub fn rules(&self) -> Vec<Rule> {
        self.db(|d| d.rules()).unwrap_or_default()
    }

    pub fn repaint(&self) {
        if let Some(c) = self.ctx.lock().unwrap().as_ref() {
            c.request_repaint();
        }
    }

    pub fn changed(&self) {
        self.dirty.store(true, Ordering::SeqCst);
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.repaint();
    }

    pub fn notice(&self, text: impl Into<String>, doc: Option<i64>, error: bool) {
        let mut s = self.status.lock().unwrap();
        s.notices.push(Notice { text: text.into(), doc, error, seen: None });
        let n = s.notices.len();
        if n > 6 {
            s.notices.drain(..n - 6);
        }
        drop(s);
        self.repaint();
    }

    fn set_working(&self, what: &str) {
        let waiting = self.queue.lock().unwrap().len();
        let mut s = self.status.lock().unwrap();
        s.working = what.to_string();
        s.waiting = waiting;
        s.stalled = false;
        drop(s);
        self.repaint();
    }

    /// The work can't go on: say why, and wait a while (or until something changes).
    async fn stall(&self, why: &str, secs: u64) {
        self.set_working(why);
        self.status.lock().unwrap().stalled = true;
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(secs)) => {}
            _ = self.wake.notified() => {}
        }
    }

    /// After a change in Settings: look at the AI afresh, and get going again.
    pub fn settings_changed(self: &Arc<Self>) {
        *self.ai_seen.lock().unwrap() = None;
        self.wake.notify_one();
        let me = self.clone();
        self.rt.spawn(async move { me.check_ai().await });
    }

    fn remember(&self, change: impl FnOnce(&mut Vec<Waiting>)) {
        let mut w = self.waiting.lock().unwrap();
        if let Some(list) = w.as_mut() {
            change(list);
            let _ = std::fs::write(config::data_dir().join("waiting.json"), serde_json::to_string(list).unwrap_or_default());
        }
    }

    /// Take up files that were still waiting when DocBox last closed.
    fn unfinished_files(&self) {
        let saved = std::fs::read_to_string(config::data_dir().join("waiting.json")).unwrap_or_default();
        let list: Vec<Waiting> = serde_json::from_str(&saved).unwrap_or_default();
        *self.waiting.lock().unwrap() = Some(vec![]);
        let jobs = list.into_iter().filter_map(|w| match w {
            Waiting::Add(p, m) => p.is_file().then_some(Job::Add(p, m)),
            Waiting::Combine(p) => p.iter().all(|f| f.is_file()).then_some(Job::Combine(p)),
        });
        self.queue_jobs(jobs.collect());
    }

    /// Queue files (a dropped folder adds everything in it, skipping hidden files).
    pub fn add_paths(&self, paths: Vec<PathBuf>) {
        let files = expand(paths);
        self.queue_jobs(files.into_iter().map(|f| Job::Add(f, false)).collect());
    }

    /// Queue pictures to become one PDF document (other files are added as usual).
    pub fn add_combined(&self, paths: Vec<PathBuf>) {
        let files = expand(paths);
        let (pics, rest): (Vec<PathBuf>, Vec<PathBuf>) = files.into_iter().partition(|f| extract::is_image(f));
        let mut jobs: Vec<Job> = rest.into_iter().map(|f| Job::Add(f, false)).collect();
        match pics.len() {
            0 => {}
            1 => jobs.push(Job::Add(pics.into_iter().next().unwrap(), false)),
            _ => jobs.push(Job::Combine(pics)),
        }
        self.queue_jobs(jobs);
    }

    fn queue_jobs(&self, jobs: Vec<Job>) {
        self.remember(|w| w.extend(jobs.iter().filter_map(Waiting::of)));
        let mut q = self.queue.lock().unwrap();
        let mut seen = self.queued.lock().unwrap();
        for j in jobs {
            match &j {
                Job::Add(p, _) => {
                    seen.insert(p.clone());
                }
                Job::Combine(ps) => seen.extend(ps.iter().cloned()),
                Job::Scan(_) | Job::Rerun(_) => {}
            }
            q.push_back(j);
        }
        let n = q.len();
        drop((q, seen));
        self.status.lock().unwrap().waiting = n;
        self.wake.notify_one();
        self.repaint();
    }
}

/// Files in what was dropped: folders are opened up; hidden files are skipped.
fn expand(paths: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut files = vec![];
        fn walk(p: &Path, out: &mut Vec<PathBuf>) {
            let hidden = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.'));
            if hidden {
                return;
            }
            if p.is_dir() {
                let mut kids: Vec<PathBuf> = std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect();
                kids.sort();
                for k in kids {
                    walk(&k, out);
                }
            } else if p.is_file() {
                out.push(p.to_path_buf());
            }
        }
        for p in paths {
            walk(&p, &mut files);
        }
        files
}

impl Engine {

    pub fn rerun(&self, id: i64) {
        self.queue.lock().unwrap().push_back(Job::Rerun(id));
        self.wake.notify_one();
    }

    /// The worker: one job at a time. If the library folder is missing (NAS
    /// not mounted), the job waits and is tried again, nothing is lost.
    pub fn start_worker(self: &Arc<Self>) {
        let me = self.clone();
        self.rt.spawn(async move {
            loop {
                let job = me.queue.lock().unwrap().pop_front();
                let Some(job) = job else {
                    me.set_working("");
                    me.wake.notified().await;
                    continue;
                };
                // No AI, no filing: find out before spending time on reading.
                let ready = match &job {
                    Job::Rerun(_) => Ok(()),
                    _ => me.ai_ready().await,
                };
                let result = match &job {
                    _ if ready.is_err() => ready,
                    Job::Add(p, mv) => me.add(p, *mv).await.map(|_| ()),
                    Job::Combine(ps) => me.combine(ps).await,
                    Job::Scan(dir) => me.scanned(dir).await,
                    Job::Rerun(id) => me.redo(*id).await,
                };
                if let Err(e) = result {
                    if e.to_string().starts_with("LIBRARY:") {
                        me.queue.lock().unwrap().push_front(job);
                        me.stall("Waiting for the library folder", 10).await;
                        continue;
                    }
                    if let Some(why) = e.to_string().strip_prefix("AI:").filter(|_| !matches!(job, Job::Rerun(_))) {
                        me.queue.lock().unwrap().push_front(job);
                        me.stall(&format!("Waiting for the AI:{why}"), 20).await;
                        continue;
                    }
                    let name = match &job {
                        Job::Add(p, _) => p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                        Job::Combine(ps) => format!("{} pictures as one document", ps.len()),
                        Job::Scan(_) => "the scan (its pages are kept and will be tried again next time DocBox starts)".into(),
                        Job::Rerun(_) => {
                            me.notice(format!("Couldn't file it again: {}", format!("{e:#}").trim_start_matches("AI: ")), None, true);
                            continue;
                        }
                    };
                    me.notice(format!("Couldn't add {name}: {e:#}"), None, true);
                }
                if let Some(done) = Waiting::of(&job) {
                    me.remember(|w| {
                        if let Some(i) = w.iter().position(|x| *x == done) {
                            w.remove(i);
                        }
                    });
                }
                let mut seen = me.queued.lock().unwrap();
                match &job {
                    Job::Add(p, _) => {
                        seen.remove(p);
                    }
                    Job::Combine(ps) => ps.iter().for_each(|p| {
                        seen.remove(p);
                    }),
                    Job::Scan(_) | Job::Rerun(_) => {}
                }
            }
        });
    }

    /// Check the library folder every few seconds (off the window's thread: a
    /// dropped network share can make a simple check hang for a while).
    pub fn start_watchers(self: &Arc<Self>) {
        let me = self.clone();
        self.status.lock().unwrap().warming = true;
        self.rt.spawn_blocking(move || {
            if let Err(e) = helper::warmup() {
                eprintln!("text recognition check: {e:#}");
                if cfg!(windows) {
                    me.notice(format!("{e:#}"), None, true);
                }
            }
            me.status.lock().unwrap().warming = false;
            me.repaint();
        });
        let me = self.clone();
        self.rt.spawn(async move {
            loop {
                let cfg = me.cfg();
                let ok = tokio::task::spawn_blocking(move || ensure_library(&cfg)).await.unwrap_or(false);
                let changed = {
                    let mut s = me.status.lock().unwrap();
                    let c = s.library_missing == ok;
                    s.library_missing = !ok;
                    c
                };
                if changed {
                    me.repaint();
                }
                if ok {
                    me.mac_asked.store(false, Ordering::SeqCst);
                    let e = me.clone();
                    let _ = tokio::task::spawn_blocking(move || e.note_share()).await;
                } else {
                    // Quietly, until the server answers (after sleep the network can take a while).
                    me.reconnect_when_up();
                }
                tokio::time::sleep(std::time::Duration::from_secs(8)).await;
            }
        });
        let me = self.clone();
        self.rt.spawn(async move { me.check_ai().await });
        // Nothing is in progress yet, so anything here is left over.
        let _ = std::fs::remove_dir_all(config::cache_dir("tmp"));
        self.unfinished_scans();
        self.unfinished_files();
        // The inbox: anything that lands in it is filed (and moved out).
        // A file is taken once its size has held still for one look, so a
        // scanner that's still writing it isn't caught halfway.
        let me = self.clone();
        self.rt.spawn(async move {
            let mut last: std::collections::HashMap<PathBuf, u64> = Default::default();
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                let dir = me.cfg().inbox_dir;
                if dir.trim().is_empty() {
                    last.clear();
                    continue;
                }
                let now: std::collections::HashMap<PathBuf, u64> = tokio::task::spawn_blocking(move || inbox_files(Path::new(&dir))).await.unwrap_or_default();
                let ready: Vec<PathBuf> = {
                    let seen = me.queued.lock().unwrap();
                    now.iter().filter(|(p, n)| last.get(*p) == Some(*n) && !seen.contains(*p)).map(|(p, _)| p.clone()).collect()
                };
                last = now;
                if !ready.is_empty() {
                    me.queue_jobs(ready.into_iter().map(|p| Job::Add(p, true)).collect());
                }
            }
        });
        // The backup is a snapshot of the whole database: every kind of change (add,
        // edit, delete) goes into the same one, a few seconds after the work is
        // finished, so it always matches the files beside it. One at start-up
        // too, in case DocBox was stopped before it could make the last one.
        self.dirty.store(true, Ordering::SeqCst);
        let me = self.clone();
        self.rt.spawn(async move {
            let mut last = me.generation.load(Ordering::SeqCst);
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                let now = me.generation.load(Ordering::SeqCst);
                let settled = std::mem::replace(&mut last, now) == now;
                let idle = {
                    let s = me.status.lock().unwrap();
                    ((s.working.is_empty() && s.waiting == 0) || s.stalled) && !s.library_missing
                };
                if settled && idle && me.dirty.load(Ordering::SeqCst) {
                    let e = me.clone();
                    if let Ok(Err(x)) = tokio::task::spawn_blocking(move || e.backup()).await {
                        eprintln!("backup: {x:#}");
                        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                    }
                }
            }
        });
    }

    /// Remember which network share the library is on, while it's connected.
    fn note_share(&self) {
        let cfg = self.cfg();
        if !cfg.library_dir.starts_with("/Volumes/") {
            return;
        }
        let Ok(out) = std::process::Command::new("/bin/df").arg("-P").arg(&cfg.library_dir).output() else { return };
        if let Some(url) = share_url(&String::from_utf8_lossy(&out.stdout)) {
            if url != cfg.library_share {
                let mut c = self.cfg.write().unwrap();
                c.library_share = url;
                let _ = c.save();
            }
        }
    }

    /// The library is missing: once its server answers, ask the Mac to connect
    /// it. Shows nothing until then, so a server that's switched off brings no messages.
    fn reconnect_when_up(self: &Arc<Self>) {
        let url = self.cfg().library_share;
        if url.is_empty() || self.mac_asked.load(Ordering::SeqCst) || self.checking.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        self.rt.spawn_blocking(move || {
            let up = share_names(&url).iter().any(|u| server_answers(u));
            if up && !me.mac_asked.swap(true, Ordering::SeqCst) {
                me.connect_library(false);
            }
            me.checking.store(false, Ordering::SeqCst);
        });
    }

    /// Ask the Mac to connect the library's network share. `asked`: with the
    /// Connect button, so say so if it doesn't work.
    pub fn connect_library(self: &Arc<Self>, asked: bool) {
        let url = self.cfg().library_share;
        {
            let mut s = self.status.lock().unwrap();
            if url.is_empty() || s.connecting {
                return;
            }
            s.connecting = true;
        }
        self.repaint();
        let me = self.clone();
        self.rt.spawn_blocking(move || {
            let names = share_names(&url);
            let up = names.iter().any(|u| server_answers(u));
            let mut ok = false;
            let mut why = String::new();
            // Always really try: the Mac can find servers in ways that a plain lookup can't.
            for u in &names {
                if let Err(e) = mount_share(u) {
                    why = e.to_string();
                }
                ok = ensure_library(&me.cfg());
                if ok {
                    break;
                }
            }
            {
                let mut s = me.status.lock().unwrap();
                s.connecting = false;
                s.library_missing = !ok;
            }
            if asked && !ok {
                let text = match (up, why.is_empty()) {
                    (false, _) => "The network drive isn't answering. Is it on?".to_string(),
                    (true, true) => "The network drive is connected, but the library folder isn't on it.".to_string(),
                    (true, false) => format!("The network drive is on, but the Mac couldn't connect it: {why}"),
                };
                me.notice(text, None, true);
            }
            me.repaint();
        });
    }

    /// Is this AI there and usable? Its name, or what's wrong. `key` is a key
    /// that's typed in but not saved yet.
    pub async fn test_ai(cfg: &Config, key: Option<&str>) -> Result<String> {
        if cfg.ai_provider == "ollama" {
            let models = Ai::new(&cfg.ollama_url).models().await.map_err(|_| anyhow!("Ollama isn't running."))?;
            let name = Ai::pick(&cfg.model, &models, false).ok_or_else(|| anyhow!("Ollama is running, but has no model that can do this. Get one with: ollama pull {}", Config::default().model))?;
            return Ok(format!("{name} (Ollama)"));
        }
        let p = Provider::from_setting(&cfg.ai_provider).ok_or_else(|| anyhow!("no AI is picked in Settings."))?;
        let key = key.filter(|k| !k.trim().is_empty()).map(String::from).unwrap_or_else(|| cfg.key(&cfg.ai_provider));
        let c = if p == Provider::Local { Cloud::local(&cfg.local_url, &key) } else { Cloud::new(p, &key) };
        if p != Provider::Local && !c.has_key() {
            bail!("{} needs an API key.", p.name());
        }
        if c.models().await?.is_empty() {
            bail!("{} has no model that can do this.", p.name());
        }
        Ok(if p == Provider::Local { format!("local server at {}", cfg.local_url) } else { p.name().to_string() })
    }

    /// Ok if the AI can be used now. Asks it at most once a minute.
    async fn ai_ready(&self) -> Result<()> {
        if self.ai_seen.lock().unwrap().is_some_and(|t| t.elapsed().as_secs() < 60) {
            return Ok(());
        }
        let cfg = self.cfg();
        let got = if cfg.ai_set_up { Self::test_ai(&cfg, None).await } else { Err(anyhow!("none is set up yet.")) };
        self.note_ai(&got);
        got.map(|_| ()).map_err(|e| anyhow!("AI: {e:#}"))
    }

    fn note_ai(&self, got: &Result<String>) {
        *self.ai_seen.lock().unwrap() = got.is_ok().then(std::time::Instant::now);
        let mut s = self.status.lock().unwrap();
        s.ai_missing = got.is_err();
        s.ai = match got {
            Ok(n) => format!("AI: {n}"),
            Err(e) => format!("AI not available: {e:#}"),
        };
        drop(s);
        self.repaint();
    }

    /// Say which AI is in use (or what's wrong with it), for the status line.
    pub async fn check_ai(&self) {
        let _ = self.ai_ready().await;
    }

    fn cloud(&self, cfg: &Config) -> Result<(Cloud, String)> {
        let p = Provider::from_setting(&cfg.ai_provider).ok_or_else(|| anyhow!("unknown AI provider {}", cfg.ai_provider))?;
        let (c, model) = match p {
            Provider::Local => (Cloud::local(&cfg.local_url, &cfg.key("local")), cfg.local_model.clone()),
            Provider::Gemini => (Cloud::new(p, &cfg.key("gemini")), cfg.gemini_model.clone()),
            Provider::Claude => (Cloud::new(p, &cfg.key("claude")), cfg.claude_model.clone()),
            Provider::OpenAI => (Cloud::new(p, &cfg.key("openai")), cfg.openai_model.clone()),
        };
        if p != Provider::Local && !c.has_key() {
            bail!("no {} API key in Settings", p.name());
        }
        Ok((c, model))
    }

    async fn cloud_model(c: &Cloud, chosen: String) -> Result<String> {
        if !chosen.is_empty() {
            return Ok(chosen);
        }
        c.models().await?.into_iter().next().ok_or_else(|| anyhow!("{} offered no models", c.provider.name()))
    }

    /// Ask the AI to file a document. `Err` = the AI can't be used now, so the
    /// document should wait. `Ok(Err)` = the AI works, but not for this one.
    async fn classify(&self, text: &str, file_name: &str) -> Result<Result<Classified, String>> {
        let types: Vec<String> = self.db(|d| d.types()).unwrap_or_default().into_iter().map(|(t, _)| t).collect();
        let system = ai::system(&types);
        let prompt = ai::prompt(text, file_name);
        let mut last = String::new();
        for _ in 0..2 {
            match self.ai_json(&system, ai::schema(), &prompt).await {
                Ok(reply) => match ai::parse_reply(&reply) {
                    Ok(c) => return Ok(Ok(c)),
                    Err(e) => last = format!("{e:#}"),
                },
                Err(e) if about_the_document(&format!("{e:#}")) => last = format!("{e:#}"),
                Err(e) => {
                    self.note_ai(&Err(anyhow!("{e:#}")));
                    bail!("AI: {e:#}");
                }
            }
        }
        Ok(Err(last))
    }

    /// Ask the AI to read a picture when Apple's text recognition found nothing.
    async fn transcribe(&self, file: &Path) -> Result<String> {
        let cfg = self.cfg();
        let tmp = config::cache_dir("tmp").join(format!("vision-{}.jpg", std::process::id()));
        let (f, t) = (file.to_path_buf(), tmp.clone());
        tokio::task::spawn_blocking(move || helper::jpeg(&f, &t, 1600)).await??;
        let bytes = std::fs::read(&tmp)?;
        let _ = std::fs::remove_file(&tmp);
        if cfg.ai_provider == "ollama" {
            let ai = Ai::new(&cfg.ollama_url);
            let models = ai.models().await?;
            let model = Ai::pick(&cfg.model, &models, true).ok_or_else(|| anyhow!("no Ollama model can read pictures"))?;
            ai.transcribe_image(&model, &bytes).await
        } else {
            let (c, chosen) = self.cloud(&cfg)?;
            let model = Self::cloud_model(&c, chosen).await?;
            c.transcribe_image(&model, &bytes).await
        }
    }

    /// Read a file's text, asking the AI to read it if it's a picture with no text found.
    async fn read_text(&self, path: &Path) -> String {
        let p = path.to_path_buf();
        let (text, _how) = tokio::task::spawn_blocking(move || extract::text(&p)).await.unwrap_or((String::new(), extract::How::None));
        if text.trim().len() < 20 && self.cfg().ai_reads_images && (extract::is_image(path) || extract::is_pdf(path)) {
            if let Ok(t) = self.transcribe(path).await {
                if t.trim().len() > text.trim().len() {
                    return extract::tidy(&t);
                }
            }
        }
        text
    }

    /// Add one file: duplicate check, read, file, copy, record.
    async fn add(&self, path: &Path, always_move: bool) -> Result<Option<i64>> {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "document".into());
        self.set_working(&format!("Reading {name}"));
        let p = path.to_path_buf();
        let (hash, size) = tokio::task::spawn_blocking(move || hash_file(&p)).await??;
        if let Some(existing) = self.db(|d| d.find_by_hash(&hash))? {
            self.notice(format!("{name} is already in DocBox as \"{}\"", existing.title), Some(existing.id), false);
            // From the inbox, a duplicate is cleared out of the way.
            if always_move {
                let _ = helper::trash(path);
            }
            return Ok(None);
        }
        let cfg = self.cfg();
        let c2 = cfg.clone();
        if !tokio::task::spawn_blocking(move || ensure_library(&c2)).await.unwrap_or(false) {
            bail!("LIBRARY: {}", cfg.library_dir);
        }
        let text = self.read_text(path).await;
        self.set_working(&format!("Filing {name}"));
        let (c, ai_done) = match self.classify(&text, &name).await? {
            Ok(c) => (c, true),
            Err(e) => {
                self.notice(format!("The AI couldn't make sense of {name}, so it's filed as Unsorted ({e})"), None, true);
                (Classified { title: title_from_file(&name), doc_type: "Unsorted".into(), ..Default::default() }, false)
            }
        };
        // Copy into the library: one folder per year added.
        let now = chrono::Local::now();
        let year = now.format("%Y").to_string();
        let lib = cfg.library();
        let (src, lib2, name2) = (path.to_path_buf(), lib.clone(), name.clone());
        let dest = tokio::task::spawn_blocking(move || -> Result<PathBuf> {
            let dir = lib2.join(&year);
            std::fs::create_dir_all(&dir).with_context(|| format!("LIBRARY: couldn't make {}", dir.display()))?;
            let dest = free_name(&dir, &name2);
            std::fs::copy(&src, &dest).with_context(|| format!("couldn't copy into {}", dir.display()))?;
            Ok(dest)
        })
        .await??;
        let stored = dest.strip_prefix(&lib).unwrap_or(&dest).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
        // Thumbnail from the original (local, quick), kept on this Mac.
        let (src, th) = (path.to_path_buf(), thumb_file(&hash));
        let _ = tokio::task::spawn_blocking(move || helper::thumb(&src, &th, 400)).await;
        let doc = Doc {
            title: if c.title.is_empty() { title_from_file(&name) } else { c.title },
            doc_type: if c.doc_type.is_empty() { "Unsorted".into() } else { c.doc_type },
            doc_date: c.doc_date,
            issuer: c.issuer,
            summary: c.summary,
            tags: c.tags,
            facts: c.facts,
            expires_on: c.expires_on,
            file_name: name.clone(),
            stored_path: stored,
            file_hash: hash,
            file_size: size,
            added_at: now.to_rfc3339(),
            body: text,
            ai_done,
            ..Default::default()
        };
        match self.db(|d| d.insert(&doc)) {
            Ok(id) => {
                // Moving: the original goes once its copy is safely in the library and recorded.
                if cfg.move_on_add || always_move {
                    let copied = std::fs::metadata(&dest).map(|m| m.len() as i64).unwrap_or(-1);
                    if copied != size {
                        self.notice(format!("{name}: the library copy looks incomplete, so the original was kept"), Some(id), true);
                    } else if let Err(e) = std::fs::remove_file(path) {
                        self.notice(format!("{name} was added, but the original couldn't be removed: {e}"), Some(id), true);
                    }
                }
                self.notice(format!("Added \"{}\" ({})", doc.title, doc.doc_type), Some(id), false);
                self.changed();
                Ok(Some(id))
            }
            Err(e) => {
                let _ = std::fs::remove_file(&dest);
                Err(e)
            }
        }
    }

    /// Several pictures (pages of one thing) -> one PDF, added as one document.
    async fn combine(&self, pics: &[PathBuf]) -> Result<()> {
        self.set_working(&format!("Putting {} pictures together", pics.len()));
        let first = pics[0].file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "Scan".into());
        let dir = config::cache_dir("tmp").join(format!("combine-{}", chrono::Local::now().timestamp_millis()));
        std::fs::create_dir_all(&dir)?;
        let out = dir.join(format!("{first} ({} pages).pdf", pics.len()));
        let (o, ps) = (out.clone(), pics.to_vec());
        tokio::task::spawn_blocking(move || helper::combine(&o, &ps)).await??;
        let added = self.add(&out, true).await;
        let _ = std::fs::remove_dir_all(&dir);
        if matches!(added, Ok(Some(_))) && self.cfg().move_on_add {
            for p in pics {
                let _ = std::fs::remove_file(p);
            }
        }
        added.map(|_| ())
    }

    /// Scanned pages, done: set them aside in a folder of their own and queue it.
    pub fn file_scan(&self, pages: Vec<PathBuf>) -> Result<()> {
        if pages.is_empty() {
            return Ok(());
        }
        let name = format!("Scan {}", chrono::Local::now().format("%Y-%m-%d %H.%M.%S"));
        let dir = config::cache_dir("scan").join("filing").join(name);
        std::fs::create_dir_all(&dir).context("couldn't set the scanned pages aside")?;
        for (i, p) in pages.iter().enumerate() {
            let (turn, area, to) = (page_turn(p), page_box(p), dir.join(format!("{:03}.jpg", i + 1)));
            std::fs::rename(p, &to).context("couldn't set the scanned pages aside")?;
            set_page_turn(&to, turn);
            set_page_box(&to, area.as_ref());
            set_page_turn(p, 0);
            set_page_box(p, None);
        }
        self.queue_jobs(vec![Job::Scan(dir)]);
        Ok(())
    }

    /// Scans that were done but not filed when DocBox last closed.
    fn unfinished_scans(&self) {
        let dirs = std::fs::read_dir(config::cache_dir("scan").join("filing"));
        let mut dirs: Vec<PathBuf> = dirs.into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        dirs.sort();
        self.queue_jobs(dirs.into_iter().map(Job::Scan).collect());
    }

    /// Scanned pages -> one PDF (pages kept exactly as scanned), added as one document.
    async fn scanned(&self, dir: &Path) -> Result<()> {
        self.set_working("Putting the scanned pages together");
        // Cut to the boxes. From here on, what was outside them is gone.
        let d = dir.to_path_buf();
        tokio::task::spawn_blocking(move || pages_in(&d).iter().try_for_each(|p| cut_page_file(p))).await??;
        let pages: Vec<(PathBuf, u32, Option<u32>)> = pages_in(dir).into_iter().map(|p| (p.clone(), page_turn(&p), None)).collect();
        if pages.is_empty() {
            let _ = std::fs::remove_dir_all(dir);
            return Ok(());
        }
        let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "Scan".into());
        let out = dir.join(format!("{name}.pdf"));
        let o = out.clone();
        tokio::task::spawn_blocking(move || crate::scanner::write_pdf(&o, &pages)).await??;
        self.add(&out, true).await?;
        let _ = std::fs::remove_dir_all(dir);
        Ok(())
    }

    /// Ask the AI again about a document already filed (keeps notes and retention).
    async fn redo(&self, id: i64) -> Result<()> {
        let Some(mut doc) = self.db(|d| d.get(id))? else { return Ok(()) };
        self.set_working(&format!("Filing {} again", doc.title));
        if doc.body.trim().is_empty() {
            let file = self.file_of(&doc);
            doc.body = self.read_text(&file).await;
        }
        let c = self.classify(&doc.body, &doc.file_name).await?.map_err(|e| anyhow!("the AI couldn't make sense of it ({e})"))?;
        if !c.title.is_empty() {
            doc.title = c.title;
        }
        if !c.doc_type.is_empty() {
            doc.doc_type = c.doc_type;
        }
        doc.doc_date = c.doc_date;
        doc.issuer = c.issuer;
        doc.summary = c.summary;
        doc.tags = c.tags;
        doc.facts = c.facts;
        doc.expires_on = c.expires_on;
        doc.ai_done = true;
        self.db(|d| d.update(&doc))?;
        self.notice(format!("Filed again: \"{}\" ({})", doc.title, doc.doc_type), Some(id), false);
        self.changed();
        Ok(())
    }

    pub fn file_of(&self, doc: &Doc) -> PathBuf {
        self.cfg().library().join(&doc.stored_path)
    }

    pub fn save(&self, doc: &Doc) -> Result<()> {
        self.db(|d| d.update(doc))?;
        self.changed();
        Ok(())
    }

    /// Remove a document: its file goes to the Trash, its details are deleted.
    pub fn remove(&self, id: i64) -> Result<()> {
        let Some(doc) = self.db(|d| d.get(id))? else { return Ok(()) };
        let file = self.file_of(&doc);
        if !self.cfg().library_ok() {
            bail!("The library folder isn't available, so its file can't be deleted. Is its drive connected?");
        }
        helper::trash(&file).with_context(|| format!("moving the file to the {}", crate::os::TRASH))?;
        self.db(|d| d.delete(id))?;
        let _ = std::fs::remove_file(thumb_file(&doc.file_hash));
        self.changed();
        Ok(())
    }

    /// Swap a document's library file for `new` (made on this Mac), whole or not at all.
    fn swap_file(&self, id: i64, new: &Path, file: &Path) -> Result<()> {
        let ext = file.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
        let beside = file.with_file_name(format!(".docbox-changing-{id}.{ext}"));
        std::fs::copy(new, &beside)?;
        let n = std::fs::metadata(new)?.len();
        if n == 0 || std::fs::metadata(&beside)?.len() != n {
            let _ = std::fs::remove_file(&beside);
            bail!("the copy in the library came out incomplete, so the file was left as it was");
        }
        std::fs::rename(&beside, file).map_err(|e| {
            let _ = std::fs::remove_file(&beside);
            e.into()
        })
    }

    /// Cut a filed document's pages to their boxes, for good: what's outside
    /// leaves the file and the searchable text. Then turn it, if asked.
    pub async fn crop_document(self: &Arc<Self>, id: i64, pages: Vec<crate::pages::Page>, turn: u32) -> Result<()> {
        self.set_working("Cropping");
        let me = self.clone();
        let done = tokio::task::spawn_blocking(move || -> Result<PathBuf> {
            let doc = me.db(|d| d.get(id))?.ok_or_else(|| anyhow!("it's no longer in DocBox"))?;
            let file = me.file_of(&doc);
            if !me.cfg().library_ok() {
                bail!("the library folder isn't available");
            }
            let pages: Vec<_> = pages.into_iter().map(|mut p| {
                p.turn = (p.turn + turn) % 360;
                p
            }).collect();
            let new = crop_dir(id).join(format!("new.{}", file.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default()));
            crate::pages::put_together(&pages, &file, &new)?;
            me.swap_file(id, &new, &file)?;
            let _ = std::fs::remove_file(thumb_file(&doc.file_hash));
            me.want_thumb(&doc);
            me.want_pages(&doc);
            Ok(new)
        })
        .await?;
        let result = match done {
            Ok(new) => {
                self.set_working("Reading the cropped document");
                let text = self.read_text(&new).await;
                self.db(|d| {
                    if let Some(mut doc) = d.get(id)? {
                        doc.body = text;
                        d.update(&doc)?;
                    }
                    Ok(())
                })
            }
            Err(e) => Err(e),
        };
        let _ = std::fs::remove_dir_all(crop_dir(id));
        self.set_working("");
        self.changed();
        result
    }

    /// Turn a filed document clockwise, in the library file itself. The new
    /// file is made here first and swapped in whole. The recorded hash stays
    /// that of the original, so adding the original again is still caught.
    pub fn turn_document(self: &Arc<Self>, id: i64, deg: u32) {
        let me = self.clone();
        self.rt.spawn_blocking(move || {
            let r = (|| -> Result<()> {
                let doc = me.db(|d| d.get(id))?.ok_or_else(|| anyhow!("it's no longer in DocBox"))?;
                let file = me.file_of(&doc);
                if !me.cfg().library_ok() {
                    bail!("the library folder isn't available");
                }
                let ext = file.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
                let tmp = config::cache_dir("tmp").join(format!("turn-{id}-{}.{ext}", chrono::Local::now().timestamp_millis()));
                let made = helper::turn(&file, &tmp, deg).and_then(|_| me.swap_file(id, &tmp, &file));
                let _ = std::fs::remove_file(&tmp);
                made?;
                let _ = std::fs::remove_file(thumb_file(&doc.file_hash));
                me.want_thumb(&doc);
                me.want_pages(&doc);
                me.changed();
                Ok(())
            })();
            if let Err(e) = r {
                me.notice(format!("Couldn't turn the document: {e:#}"), Some(id), true);
            }
        });
    }

    /// Switch to another database file (from Settings).
    pub fn reopen(&self, path: &Path) -> Result<()> {
        let db = Db::open(path, &config::data_dir().join("backups"))?;
        *self.db.lock().unwrap() = db;
        self.changed();
        Ok(())
    }

    fn deliver(&self, key: String, image: Option<egui::ColorImage>) {
        self.pictures.lock().unwrap().push(Picture { key, image });
        self.repaint();
    }

    /// Load (making it if needed) a document's thumbnail; arrives in `pictures` as
    /// "t<file hash>" (never by id: a deleted document's id is used again for the next one).
    pub fn want_thumb(self: &Arc<Self>, doc: &Doc) {
        let me = self.clone();
        let (key, th, file) = (format!("t{}", doc.file_hash), thumb_file(&doc.file_hash), self.file_of(doc));
        self.rt.spawn_blocking(move || {
            if !th.exists() && file.exists() {
                let _ = helper::thumb(&file, &th, 400);
            }
            me.deliver(key, load_png(&th));
        });
    }

    /// A page as stored, large, for the crop box; arrives under `key`.
    pub fn want_large(self: &Arc<Self>, page: &Path, key: String) {
        let (me, page) = (self.clone(), page.to_path_buf());
        self.rt.spawn_blocking(move || {
            let img = image::open(&page).ok().map(|i| {
                let i = if i.width().max(i.height()) > 2000 { i.resize(2000, 2000, image::imageops::FilterType::Triangle) } else { i };
                let i = i.to_rgba8();
                egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], i.as_raw())
            });
            me.deliver(key, img);
        });
    }

    /// A small picture of a scanned page, as it will be filed; arrives in `pictures` under `key`.
    pub fn want_scan(self: &Arc<Self>, page: &Path, key: String) {
        let (me, page) = (self.clone(), page.to_path_buf());
        self.rt.spawn_blocking(move || {
            let (turn, area) = (page_turn(&page), page_box(&page));
            let img = image::open(&page).ok().map(|i| {
                let i = match area {
                    Some(b) => image::DynamicImage::ImageRgb8(flatterscan::cut_page(&i.to_rgb8(), &b)),
                    None => i,
                };
                let i = i.thumbnail(480, 480);
                let i = match turn {
                    90 => i.rotate90(),
                    180 => i.rotate180(),
                    270 => i.rotate270(),
                    _ => i,
                }
                .to_rgba8();
                egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], i.as_raw())
            });
            me.deliver(key, img);
        });
    }

    /// A large picture of the first page, made fresh each time (nothing is
    /// kept on disk); arrives as "p<hash>:0" plus a "p<hash>:count".
    pub fn want_pages(self: &Arc<Self>, doc: &Doc) {
        let me = self.clone();
        let (hash, file) = (doc.file_hash.clone(), self.file_of(doc));
        self.rt.spawn_blocking(move || {
            let tmp = config::cache_dir("tmp").join(format!("preview-{hash}.jpg"));
            let img = helper::jpeg(&file, &tmp, 1600).ok().and_then(|_| load_png(&tmp));
            let _ = std::fs::remove_file(&tmp);
            me.deliver(format!("p{hash}:count:{}", if img.is_some() { 1 } else { 0 }), None);
            if img.is_some() {
                me.deliver(format!("p{hash}:0"), img);
            }
        });
    }

    /// Earlier versions kept every page as a picture; that cache is no longer used.
    pub fn clear_old_page_cache() {
        let _ = std::fs::remove_dir_all(config::data_dir().join("pages"));
    }
}

impl Engine {
    /// Save a copy of the database into the library folder, next to the
    /// documents, so the two can't get separated (the database lives on this Mac).
    pub fn backup(&self) -> Result<()> {
        self.db(|d| d.tidy())?;
        let cfg = self.cfg();
        if !ensure_library(&cfg) {
            bail!("the library folder isn't available");
        }
        let lib = cfg.library();
        let tmp = lib.join(".DocBox database backup.tmp");
        let _ = std::fs::remove_file(&tmp);
        self.dirty.store(false, Ordering::SeqCst);
        let made = self.db(|d| d.copy_to(&tmp)).and_then(|_| Ok(std::fs::rename(&tmp, lib.join(BACKUP_NAME))?));
        if made.is_err() {
            self.dirty.store(true, Ordering::SeqCst);
        }
        made
    }

    /// One JSON job for whichever AI is set up.
    async fn ai_json(&self, system: &str, schema: serde_json::Value, prompt: &str) -> Result<String> {
        let cfg = self.cfg();
        if cfg.ai_provider == "ollama" {
            let ai = Ai::new(&cfg.ollama_url);
            let models = ai.models().await.map_err(|_| anyhow!("Ollama isn't running"))?;
            let model = Ai::pick(&cfg.model, &models, false).ok_or_else(|| anyhow!("Ollama has no usable model"))?;
            ai.json_task(&model, system, schema, prompt).await
        } else {
            let (c, chosen) = self.cloud(&cfg)?;
            let model = Self::cloud_model(&c, chosen).await?;
            c.json_task(&model, system, schema, prompt).await
        }
    }

    /// Answer a question from the documents: the answer, and the documents it used.
    pub async fn ask(&self, question: &str) -> Result<(String, Vec<Doc>)> {
        let words = crate::ai::question_words(question);
        let found = self.db(|d| d.search_any(&words, 6))?;
        let mut detail = String::new();
        for d in &found {
            let full = self.db(|db| db.get(d.id))?.unwrap_or_else(|| d.clone());
            detail.push_str(&crate::ai::doc_for_question(&full));
        }
        // A short list of everything else, for questions like "what expires this year?"
        let mut catalog = String::new();
        for d in self.db(|d| d.all())?.iter().take(120) {
            if found.iter().any(|f| f.id == d.id) {
                continue;
            }
            catalog.push_str(&format!("[{}] {} | {} | dated {} | expires {}\n", d.id, d.title, d.doc_type, d.doc_date, d.expires_on));
        }
        let prompt = format!(
            "Today is {}.\n\nQuestion: {question}\n\nDocuments that seem to match, in detail:\n{}\nOther documents (titles only):\n{}",
            chrono::Local::now().format("%Y-%m-%d"),
            if detail.is_empty() { "(none)\n".to_string() } else { detail },
            if catalog.is_empty() { "(none)\n".to_string() } else { catalog }
        );
        let reply = self.ai_json(crate::ai::ASK, crate::ai::ask_schema(), &prompt).await?;
        let (answer, ids) = crate::ai::parse_answer(&reply)?;
        let mut used = vec![];
        for id in ids {
            if let Some(d) = self.db(|db| db.get(id))? {
                used.push(d);
            }
        }
        Ok((answer, used))
    }
}

/// Files in the inbox folder with their sizes (not hidden, not half-downloaded).
fn inbox_files(dir: &Path) -> std::collections::HashMap<PathBuf, u64> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_str()?.to_string();
            let partial = [".part", ".crdownload", ".download", ".tmp"].iter().any(|x| name.ends_with(x));
            if name.starts_with('.') || partial || !p.is_file() {
                return None;
            }
            Some((p, e.metadata().ok()?.len()))
        })
        .collect()
}

/// The library folder is usable; a local one is created if missing. One on a
/// network volume (/Volumes/...) is never created: it means the share isn't mounted.
pub fn ensure_library(cfg: &Config) -> bool {
    let lib = cfg.library();
    if lib.is_dir() {
        return std::fs::read_dir(&lib).is_ok();
    }
    if lib.starts_with("/Volumes") {
        return false;
    }
    std::fs::create_dir_all(&lib).is_ok()
}

/// `df -P` output -> "smb://user:@server/share", never with a password.
fn share_url(df: &str) -> Option<String> {
    let from = df.lines().last()?.split_whitespace().next()?.strip_prefix("//")?;
    let (user, rest) = from.split_once('@').map(|(u, r)| (Some(u), r)).unwrap_or((None, from));
    Some(match user {
        Some(u) => format!("smb://{}:@{rest}", u.split(':').next().unwrap_or("")),
        None => format!("smb://{rest}"),
    })
}

/// The share under each name its server might go by. The plain name ("nas")
/// often comes from the router, so it can't be looked up while a VPN is on;
/// ".local" is announced by the server itself and still can.
fn share_names(url: &str) -> Vec<String> {
    let rest = url.trim_start_matches("smb://");
    let (user, rest) = rest.split_once('@').map(|(u, r)| (format!("{u}@"), r)).unwrap_or((String::new(), rest));
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let mut v = vec![url.to_string()];
    if !host.contains('.') && !host.contains(':') {
        v.push(format!("smb://{user}{host}.local/{path}"));
    }
    v
}

/// Does the file server in "smb://user:@server/share" answer?
fn server_answers(url: &str) -> bool {
    use std::net::ToSocketAddrs;
    let rest = url.trim_start_matches("smb://");
    let host = rest.split_once('@').map(|(_, r)| r).unwrap_or(rest).split('/').next().unwrap_or("");
    let addrs = (host, 445).to_socket_addrs().into_iter().flatten();
    addrs.into_iter().any(|a| std::net::TcpStream::connect_timeout(&a, std::time::Duration::from_secs(3)).is_ok())
}

/// Ask the Mac to connect a share, as double-clicking it would.
pub fn mount_share(url: &str) -> Result<()> {
    let out = std::process::Command::new("/usr/bin/osascript").args(["-e", "on run a", "-e", "mount volume (item 1 of a)", "-e", "end run", url]).output()?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(())
}

pub fn thumb_file(hash: &str) -> PathBuf {
    config::cache_dir("thumbs").join(format!("{hash}.png"))
}

/// Pages scanned but not yet Done wait here, in order.
fn pages_dir() -> PathBuf {
    let d = config::cache_dir("scan").join("pages");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn pages_in(dir: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
    let mut v: Vec<PathBuf> = files.filter(|p| p.extension().is_some_and(|e| e == "jpg")).collect();
    v.sort();
    v
}

pub fn waiting_pages() -> Vec<PathBuf> {
    pages_in(&pages_dir())
}

/// How far a scanned page is turned clockwise (kept beside it as "<page>.turn").
pub fn page_turn(p: &Path) -> u32 {
    std::fs::read_to_string(p.with_extension("turn")).ok().and_then(|s| s.trim().parse().ok()).filter(|t| [90, 180, 270].contains(t)).unwrap_or(0)
}

pub fn set_page_turn(p: &Path, turn: u32) {
    let f = p.with_extension("turn");
    let _ = if turn % 360 == 0 { std::fs::remove_file(f) } else { std::fs::write(f, (turn % 360).to_string()) };
}

/// The box a scanned page will be cut to (kept beside it as "<page>.box"), if any.
pub fn page_box(p: &Path) -> Option<PageBox> {
    let s = std::fs::read_to_string(p.with_extension("box")).ok()?;
    let v: Vec<f64> = s.split_whitespace().filter_map(|x| x.parse().ok()).collect();
    (v.len() == 5 && v[2] >= 1.0 && v[3] >= 1.0).then(|| PageBox { x: v[0], y: v[1], w: v[2], h: v[3], angle: v[4] })
}

pub fn set_page_box(p: &Path, b: Option<&PageBox>) {
    let f = p.with_extension("box");
    let _ = match b {
        Some(b) => std::fs::write(f, format!("{} {} {} {} {}", b.x, b.y, b.w, b.h, b.angle)),
        None => std::fs::remove_file(f),
    };
}

/// The paper on a scanned page, if its edges are clear.
pub fn paper_on(p: &Path) -> Option<PageBox> {
    let data = std::fs::read(p).ok()?;
    let dpi = crate::scanner::jpeg_info(&data).ok()?.dpi;
    let img = image::load_from_memory_with_format(&data, image::ImageFormat::Jpeg).ok()?.to_rgb8();
    flatterscan::find_edges(&img, Some(dpi as f32))
}

/// Cut a waiting page to its box. Safe to stop anywhere and do again: the box
/// is only forgotten once the cut page is complete, and never applied twice.
fn cut_page_file(p: &Path) -> Result<()> {
    let ready = p.with_extension("cut");
    if let Some(b) = page_box(p) {
        let data = std::fs::read(p)?;
        let dpi = crate::scanner::jpeg_info(&data)?.dpi;
        std::fs::write(&ready, crate::crop::cut_jpeg(&data, &b, dpi)?)?;
        std::fs::remove_file(p.with_extension("box"))?;
    }
    if ready.exists() {
        std::fs::rename(&ready, p)?;
    }
    Ok(())
}

/// Where a filed document's pages wait while they're being cropped.
pub fn crop_dir(id: i64) -> PathBuf {
    config::cache_dir("tmp").join(format!("crop-{id}"))
}

pub fn remove_page(p: &Path) {
    let _ = std::fs::remove_file(p);
    set_page_turn(p, 0);
    set_page_box(p, None);
}

pub fn new_page_file() -> PathBuf {
    pages_dir().join(format!("{}.jpg", chrono::Local::now().timestamp_millis()))
}

pub fn load_png(path: &Path) -> Option<egui::ColorImage> {
    let img = image::open(path).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn whose_fault() {
        for e in ["Claude declined to process this document.", "Gemini gave no answer (SAFETY).", "Ollama error 400 Bad Request: too long"] {
            assert!(about_the_document(e), "{e}");
        }
        for e in ["Ollama isn't running", "Gemini: that API key isn't valid (401)", "ChatGPT is out of credit (429)", "Claude took too long to answer.", "Ollama error 500: model requires more system memory"] {
            assert!(!about_the_document(e), "{e}");
        }
    }
    #[test]
    fn shares() {
        let df = "Filesystem 512-blocks Used Available Capacity Mounted on\n//GUEST:secret@nas/nas 1 1 1 5% /Volumes/nas\n";
        assert_eq!(share_url(df).as_deref(), Some("smb://GUEST:@nas/nas"));
        assert_eq!(share_url("h\n//nas/docs 1 1 1 5% /Volumes/docs").as_deref(), Some("smb://nas/docs"));
        assert_eq!(share_url("h\n/dev/disk4s1 1 1 1 5% /Volumes/m.2"), None);
        assert_eq!(share_names("smb://GUEST:@nas/nas"), ["smb://GUEST:@nas/nas", "smb://GUEST:@nas.local/nas"]);
        assert_eq!(share_names("smb://192.168.0.12/nas"), ["smb://192.168.0.12/nas"]);
        assert!(!server_answers("smb://GUEST:@127.0.0.1.invalid/x"));
    }
    #[test]
    fn names() {
        let dir = std::env::temp_dir().join(format!("docbox-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Bill.pdf"), "x").unwrap();
        assert_eq!(free_name(&dir, "Bill.pdf").file_name().unwrap(), "Bill (2).pdf");
        assert_eq!(free_name(&dir, "a/b:c.txt").file_name().unwrap(), "a-b-c.txt");
        assert_eq!(title_from_file("scan_2024-03-01_warranty.pdf"), "Scan 2024 03 01 Warranty");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
