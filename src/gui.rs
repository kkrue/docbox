//! The window: toolbar with search, a grid of thumbnails, the document view
//! (original pages under a strip of details), and the Edit, Review and
//! Settings windows. Viewing is read-only; all changes happen in Edit.

use eframe::egui::{self, Color32, RichText, Sense, TextureHandle, Vec2};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use crate::config::Config;
use crate::engine::Engine;
use crate::model::{Doc, Fact, Rule};
use crate::retention;

/// A file dialog's answer, picked up on the next frame.
type Picked = Arc<Mutex<Option<(&'static str, Vec<PathBuf>)>>>;

pub struct App {
    eng: Arc<Engine>,
    gen: u64,
    search: String,
    type_filter: String,
    shown_for: (String, String, String),
    docs: Vec<Doc>,
    types: Vec<(String, i64)>,
    rules: Vec<Rule>,
    due: Vec<(Doc, chrono::NaiveDate)>,
    /// Every document (without text), for Review and Expiring.
    all: Vec<Doc>,
    textures: HashMap<String, TextureHandle>,
    asked: HashSet<String>,
    page_counts: HashMap<String, usize>,
    open: Option<Doc>,
    edit: Option<Edit>,
    settings: Option<Settings>,
    review: bool,
    confirm_remove: Option<(i64, String)>,
    message: Option<String>,
    picked: Picked,
    focus_search: bool,
    expiring: bool,
    ask: Option<Ask>,
    scan: Option<crate::scan_window::ScanWindow>,
    setup: Option<Setup>,
    update: Option<crate::update::Release>,
    updating: bool,
    update_news: Arc<Mutex<Option<UpdateNews>>>,
}

/// First start: the AI being picked, and the check that's going on.
struct Setup {
    s: Settings,
    busy: bool,
    error: Option<String>,
    result: Arc<Mutex<Option<Result<String, String>>>>,
}

enum UpdateNews {
    Available(crate::update::Release),
    Installed,
    Failed(String),
}

/// The Ask window: a question and, once the AI is done, its answer.
struct Ask {
    question: String,
    asked: String,
    result: Arc<Mutex<Option<Result<(String, Vec<Doc>), String>>>>,
    busy: bool,
    focus: bool,
}

/// Days until (or, negative, since) a date.
fn days_until(date: &str, today: chrono::NaiveDate) -> Option<i64> {
    chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").ok().map(|d| (d - today).num_days())
}

struct Edit {
    doc: Doc,
    tags: String,
    facts: String,
    ret_mode: String,
    ret_years: i64,
    ret_until: String,
    /// Turned clockwise by this much, applied on Save.
    turn: u32,
    crop: Option<EditCrop>,
}

/// Cropping a filed document: its pages, and the one on show. Applied on Save.
struct EditCrop {
    pages: Vec<crate::pages::Page>,
    at: usize,
    view: crate::crop::CropView,
    open: bool,
    loading: Arc<Mutex<Option<Result<Vec<crate::pages::Page>, String>>>>,
    asked: HashSet<usize>,
}

impl EditCrop {
    fn cuts(&self) -> bool {
        self.pages.iter().any(|p| p.area.is_some())
    }
}

struct Settings {
    cfg: Config,
    keys: HashMap<&'static str, String>,
    show_key: bool,
    models: Arc<Mutex<Vec<String>>>,
    rules: Vec<Rule>,
    new_rule: String,
    db_moved_to: Option<String>,
}

const KEY_NAMES: [&str; 4] = ["gemini", "claude", "openai", "local"];

impl App {
    pub fn new(cc: &eframe::CreationContext, eng: Arc<Engine>) -> Self {
        *eng.ctx.lock().unwrap() = Some(cc.egui_ctx.clone());
        crate::look::apply(&cc.egui_ctx);
        let mut app = Self {
            eng,
            gen: 0,
            search: String::new(),
            type_filter: String::new(),
            shown_for: Default::default(),
            docs: vec![],
            types: vec![],
            rules: vec![],
            due: vec![],
            all: vec![],
            textures: HashMap::new(),
            asked: HashSet::new(),
            page_counts: HashMap::new(),
            open: None,
            edit: None,
            settings: None,
            review: false,
            confirm_remove: None,
            message: None,
            picked: Arc::new(Mutex::new(None)),
            focus_search: true,
            expiring: false,
            ask: None,
            scan: None,
            setup: None,
            update: None,
            updating: false,
            update_news: Default::default(),
        };
        if !app.eng.cfg().ai_set_up {
            app.setup = Some(Setup { s: app.settings_now(), busy: false, error: None, result: Default::default() });
        }
        app.look_for_update(&cc.egui_ctx);
        app
    }

    /// First start: nothing is filed until an AI is picked and answers.
    fn setup_window(&mut self, ctx: &egui::Context) {
        let Some(mut u) = self.setup.take() else { return };
        if let Some(got) = u.result.lock().unwrap().take() {
            u.busy = false;
            match got {
                Ok(name) => {
                    u.s.cfg.ai_set_up = true;
                    match self.apply_settings(&mut u.s) {
                        Ok(()) => {
                            self.eng.notice(format!("Ready. Documents are filed by {name}."), None, false);
                            return;
                        }
                        Err(e) => u.error = Some(format!("{e:#}")),
                    }
                }
                Err(e) => u.error = Some(e),
            }
        }
        let picked = u.s.cfg.ai_provider.clone();
        let click = crate::setup::show(ctx, &mut u.s.cfg, &mut u.s.keys, &mut u.s.show_key, u.busy, u.error.as_deref());
        if u.s.cfg.ai_provider != picked {
            u.error = None;
        }
        match click {
            crate::setup::Click::Check => {
                (u.busy, u.error) = (true, None);
                let (cfg, slot, c) = (u.s.cfg.clone(), u.result.clone(), ctx.clone());
                let key = u.s.keys.get(cfg.ai_provider.as_str()).cloned().unwrap_or_default();
                self.eng.rt.spawn(async move {
                    let got = Engine::test_ai(&cfg, Some(&key)).await.map_err(|e| {
                        let more = if cfg.ai_provider == "ollama" { " Get it at ollama.com, start it, then try again." } else { "" };
                        format!("{e:#}{}", if format!("{e:#}").contains("isn't running") { more } else { "" })
                    });
                    *slot.lock().unwrap() = Some(got);
                    c.request_repaint();
                });
            }
            crate::setup::Click::ChooseLibrary => self.ask_files(ctx, "setup-library"),
            crate::setup::Click::Later => return,
            crate::setup::Click::None => {}
        }
        self.setup = Some(u);
    }

    /// Look for a newer version on GitHub (quietly; at most one question a day).
    fn look_for_update(&self, ctx: &egui::Context) {
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        if crate::update::enabled() && self.eng.cfg().update_later <= today {
            let (slot, c) = (self.update_news.clone(), ctx.clone());
            self.eng.rt.spawn(async move {
                if let Ok(Some(rel)) = crate::update::check().await {
                    *slot.lock().unwrap() = Some(UpdateNews::Available(rel));
                    c.request_repaint();
                }
            });
        }
    }

    fn update_window(&mut self, ctx: &egui::Context) {
        let news = self.update_news.lock().unwrap().take();
        match news {
            Some(UpdateNews::Available(r)) => self.update = Some(r),
            Some(UpdateNews::Installed) => {
                // Start the new copy; it waits for this one to close.
                if let Ok(exe) = std::env::current_exe() {
                    let _ = std::process::Command::new(exe).env("DOCBOX_RESTART", "1").spawn();
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Some(UpdateNews::Failed(e)) => {
                (self.update, self.updating) = (None, false);
                self.eng.notice(format!("Couldn't update: {e}"), None, true);
            }
            None => {}
        }
        let Some(rel) = self.update.clone().filter(|_| self.setup.is_none()) else { return };
        let (mut now, mut later) = (false, false);
        egui::Window::new("Update").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).order(egui::Order::Foreground).show(ctx, |ui| {
            ui.label(RichText::new(format!("DocBox {} is available", rel.version)).size(16.0).strong());
            ui.label(format!("You have version {}. DocBox will restart when it's done.", crate::update::VERSION));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if self.updating {
                    ui.spinner();
                    ui.label("Updating…");
                } else {
                    now = ui.button(RichText::new("Update Now").strong()).clicked();
                    later = ui.button("Not Now").clicked();
                }
            });
        });
        if later {
            self.update = None;
            let mut c = self.eng.cfg.write().unwrap();
            c.update_later = (chrono::Local::now() + chrono::Duration::days(1)).format("%Y-%m-%d").to_string();
            let _ = c.save();
        }
        if now {
            self.updating = true;
            let (slot, c) = (self.update_news.clone(), ctx.clone());
            self.eng.rt.spawn(async move {
                *slot.lock().unwrap() = Some(match crate::update::install(&rel).await {
                    Ok(()) => UpdateNews::Installed,
                    Err(e) => UpdateNews::Failed(format!("{e:#}")),
                });
                c.request_repaint();
            });
        }
    }

    fn reload(&mut self) {
        let g = self.eng.generation.load(Ordering::SeqCst);
        let sort = self.eng.cfg().sort;
        let key = (self.search.clone(), self.type_filter.clone(), sort.clone());
        if g == self.gen && key == self.shown_for {
            return;
        }
        let structural = g != self.gen;
        self.gen = g;
        self.shown_for = key;
        match self.eng.db(|d| d.search(&self.search, &self.type_filter, &sort)) {
            Ok(d) => self.docs = d,
            Err(e) => self.message = Some(format!("Search failed: {e:#}")),
        }
        if structural {
            self.types = self.eng.db(|d| d.types()).unwrap_or_default();
            self.rules = self.eng.rules();
            let today = chrono::Local::now().date_naive();
            self.all = self.eng.db(|d| d.all()).unwrap_or_default();
            // Forget the pictures of documents that are gone.
            let here: HashSet<&str> = self.all.iter().map(|d| d.file_hash.as_str()).collect();
            let keep = |k: &str| k.starts_with("scan:") || here.contains(k.get(1..).unwrap_or("").split(':').next().unwrap_or(""));
            self.textures.retain(|k, _| keep(k));
            self.asked.retain(|k| keep(k));
            self.page_counts.retain(|k, _| here.contains(k.as_str()));
            let mut due: Vec<(Doc, chrono::NaiveDate)> = self
                .all
                .clone()
                .into_iter()
                .filter_map(|d| retention::due(&d, &self.rules).filter(|x| *x <= today).map(|x| (d, x)))
                .collect();
            due.sort_by_key(|(_, x)| *x);
            self.due = due;
            // The open document may have changed (edited, filed again, removed).
            if let Some(o) = &self.open {
                self.open = self.eng.db(|d| d.get(o.id)).ok().flatten();
            }
        }
    }

    fn take_pictures(&mut self, ctx: &egui::Context) {
        let pics: Vec<_> = std::mem::take(&mut *self.eng.pictures.lock().unwrap());
        for p in pics {
            if let Some(rest) = p.key.strip_prefix('p').and_then(|r| r.split_once(":count:")) {
                if let Ok(n) = rest.1.parse() {
                    self.page_counts.insert(rest.0.to_string(), n);
                }
                continue;
            }
            if let Some(img) = p.image {
                let t = ctx.load_texture(&p.key, img, egui::TextureOptions::LINEAR);
                self.textures.insert(p.key, t);
            }
        }
    }

    fn take_picked(&mut self) {
        let got = self.picked.lock().unwrap().take();
        let Some((what, paths)) = got else { return };
        match what {
            "add" => self.eng.add_paths(paths),
            "combine" => self.eng.add_combined(paths),
            "inbox" => {
                if let (Some(s), Some(p)) = (self.settings.as_mut(), paths.first()) {
                    s.cfg.inbox_dir = p.display().to_string();
                }
            }
            "library" => {
                if let (Some(s), Some(p)) = (self.settings.as_mut(), paths.first()) {
                    s.cfg.library_dir = p.display().to_string();
                }
            }
            "setup-library" => {
                if let (Some(u), Some(p)) = (self.setup.as_mut(), paths.first()) {
                    u.s.cfg.library_dir = p.display().to_string();
                }
            }
            "database" => {
                if let (Some(s), Some(p)) = (self.settings.as_mut(), paths.first()) {
                    let mut p = p.clone();
                    if p.extension().is_none() {
                        p.set_extension("db");
                    }
                    s.cfg.database_path = p.display().to_string();
                }
            }
            _ => {}
        }
    }

    fn ask_files(&self, ctx: &egui::Context, what: &'static str) {
        let slot = self.picked.clone();
        let ctx = ctx.clone();
        let cfg = self.eng.cfg();
        crate::dialogs::after_frame(move || {
            let got: Option<Vec<PathBuf>> = match what {
                "add" => rfd::FileDialog::new().set_title("Add documents").pick_files(),
                "combine" => rfd::FileDialog::new()
                    .set_title("Pictures to put together as one document (in this order)")
                    .add_filter("Pictures", crate::extract::IMAGE_EXTS)
                    .pick_files()
                    .map(|mut v| {
                        v.sort();
                        v
                    }),
                "inbox" => rfd::FileDialog::new().set_title("Inbox folder").pick_folder().map(|p| vec![p]),
                "library" | "setup-library" => rfd::FileDialog::new().set_title("Library folder").set_directory(&cfg.library_dir).pick_folder().map(|p| vec![p]),
                _ => rfd::FileDialog::new()
                    .set_title("Database file (an existing DocBox database, or a new name to move yours there)")
                    .add_filter("DocBox database", &["db"])
                    .set_file_name("docbox.db")
                    .save_file()
                    .map(|p| vec![p]),
            };
            if let Some(p) = got {
                *slot.lock().unwrap() = Some((what, p));
                ctx.request_repaint();
            }
        });
    }

    fn open_doc(&mut self, id: i64) {
        if let Ok(Some(d)) = self.eng.db(|db| db.get(id)) {
            let key = format!("p{}", d.file_hash);
            if self.asked.insert(key) {
                self.eng.want_pages(&d);
            }
            self.open = Some(d);
        }
    }

    fn start_edit(&mut self, d: &Doc) {
        let own = d.retention.trim();
        let (mode, years, until) = if let Some(n) = own.strip_prefix("years:") {
            ("years", n.parse().unwrap_or(7), String::new())
        } else if let Some(u) = own.strip_prefix("until:") {
            ("until", 7, u.to_string())
        } else if own == "forever" {
            ("forever", 7, String::new())
        } else if own == "review" {
            ("review", 7, String::new())
        } else {
            ("", 7, String::new())
        };
        self.edit = Some(Edit {
            doc: d.clone(),
            tags: d.tags_text(),
            facts: d.facts.iter().map(|f| format!("{}: {}", f.label, f.value)).collect::<Vec<_>>().join("\n"),
            ret_mode: mode.into(),
            ret_years: years,
            ret_until: until,
            turn: 0,
            crop: None,
        });
    }

    fn open_settings(&mut self) {
        self.settings = Some(self.settings_now());
    }

    fn settings_now(&self) -> Settings {
        let cfg = self.eng.cfg();
        let models = Arc::new(Mutex::new(vec![]));
        let (m2, url) = (models.clone(), cfg.ollama_url.clone());
        self.eng.rt.spawn(async move {
            if let Ok(list) = crate::ai::Ai::new(&url).models().await {
                *m2.lock().unwrap() = list.into_iter().filter(|m| m.has("completion")).map(|m| m.name).collect();
            }
        });
        Settings {
            keys: KEY_NAMES.iter().map(|k| (*k, String::new())).collect(),
            cfg,
            show_key: false,
            models,
            rules: self.eng.rules(),
            new_rule: String::new(),
            db_moved_to: None,
        }
    }

    // ------------------------------------------------------------------ toolbar

    fn toolbar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if self.open.is_some() {
                    if ui.button("◀ All Documents").clicked() {
                        self.open = None;
                    }
                }
                ui.menu_button("Add", |ui| {
                    if ui.button("Documents…").on_hover_text("Or drop files or folders anywhere in the window").clicked() {
                        self.ask_files(ctx, "add");
                        ui.close_menu();
                    }
                    if ui.button("Photos as One Document…").on_hover_text(format!("Pages of one thing, put together as a PDF.\nOr hold {} while dropping pictures.", crate::os::ALT)).clicked() {
                        self.ask_files(ctx, "combine");
                        ui.close_menu();
                    }
                });
                if ui.button("Scan…").on_hover_text("Scan pages from your scanner").clicked() && self.scan.is_none() {
                    self.scan = Some(crate::scan_window::ScanWindow::new(&self.eng));
                }
                let r = ui.add(egui::TextEdit::singleline(&mut self.search).hint_text("Search everything…").desired_width(280.0));
                if self.focus_search {
                    r.request_focus();
                    self.focus_search = false;
                }
                if r.changed() {
                    self.open = None;
                }
                if !self.search.is_empty() && ui.small_button("×").on_hover_text("Clear the search").clicked() {
                    self.search.clear();
                }
                let label = if self.type_filter.is_empty() { "All types".to_string() } else { self.type_filter.clone() };
                egui::ComboBox::from_id_salt("type").selected_text(label).width(170.0).show_ui(ui, |ui| {
                    if ui.selectable_label(self.type_filter.is_empty(), "All types").clicked() {
                        self.type_filter.clear();
                        self.open = None;
                    }
                    for (t, n) in self.types.clone() {
                        if n == 0 {
                            continue;
                        }
                        if ui.selectable_label(self.type_filter == t, format!("{t}  ({n})")).clicked() {
                            self.type_filter = t;
                            self.open = None;
                        }
                    }
                });
                let mut sort = self.eng.cfg().sort;
                let before = sort.clone();
                egui::ComboBox::from_id_salt("sort")
                    .selected_text(if sort == "date" { "By document date" } else { "Newest added" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut sort, "added".to_string(), "Newest added");
                        ui.selectable_value(&mut sort, "date".to_string(), "By document date");
                    });
                if sort != before {
                    let mut c = self.eng.cfg.write().unwrap();
                    c.sort = sort;
                    let _ = c.save();
                }
                if ui.button("Ask…").on_hover_text("Ask a question about your documents").clicked() {
                    self.ask = Some(Ask { question: String::new(), asked: String::new(), result: Arc::new(Mutex::new(None)), busy: false, focus: true });
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Settings").clicked() {
                        self.open_settings();
                    }
                    let today = chrono::Local::now().date_naive();
                    let soon = self.expiring_docs(today).iter().filter(|(_, d)| *d >= 0).count();
                    let b = if soon > 0 { egui::Button::new(RichText::new(format!("Expiring ({soon})")).strong()) } else { egui::Button::new("Expiring") };
                    if ui.add(b).on_hover_text("Warranties, policies and the like ending in the next 60 days").clicked() {
                        self.expiring = true;
                    }
                    let n = self.due.len();
                    let b = if n > 0 { egui::Button::new(RichText::new(format!("Review ({n})")).strong()) } else { egui::Button::new("Review") };
                    if ui.add(b).on_hover_text("Documents whose retention period is up").clicked() {
                        self.review = true;
                    }
                });
            });
            // Status: the library, the worker, recent events.
            let s = self.eng.status.lock().unwrap().clone();
            if s.library_missing {
                let cfg = self.eng.cfg();
                ui.horizontal(|ui| {
                    if s.connecting {
                        ui.spinner();
                        ui.label("Connecting to the network drive…");
                    } else {
                        ui.colored_label(
                            crate::look::RED,
                            format!("The library folder isn't available ({}). New documents wait until it's back.", cfg.library_dir),
                        );
                        if !cfg.library_share.is_empty() && ui.button("Connect").on_hover_text("Ask the Mac to connect the network drive").clicked() {
                            self.eng.connect_library(true);
                        }
                    }
                });
            }
            if s.stalled && s.ai_missing {
                ui.horizontal(|ui| {
                    ui.colored_label(crate::look::ORANGE, &s.working);
                    let n = s.waiting;
                    ui.label(if n == 1 { "1 document waits until it's back.".to_string() } else { format!("{n} documents wait until it's back.") });
                    if ui.button("Settings").clicked() {
                        self.open_settings();
                    }
                });
            } else if !s.working.is_empty() && !s.library_missing {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(&s.working);
                    if s.warming && s.working.starts_with("Reading") {
                        ui.label("(getting text recognition ready; this can take a minute after an update)");
                    }
                    if s.waiting > 0 {
                        crate::look::soft(ui, format!("({} more waiting)", s.waiting));
                    }
                });
            }
            ui.add_space(2.0);
        });
    }

    /// Brief messages, like Recipe Box's: nothing to click, gone in a few
    /// seconds. The time only runs while DocBox is in front.
    fn messages(&mut self, ctx: &egui::Context) {
        let front = ctx.input(|i| i.viewport().focused) != Some(false);
        let list = {
            let mut s = self.eng.status.lock().unwrap();
            if front {
                for n in s.notices.iter_mut() {
                    n.seen.get_or_insert_with(std::time::Instant::now);
                }
            }
            s.notices.retain(|n| n.seen.is_none_or(|t| t.elapsed().as_secs_f32() < if n.error { 7.0 } else { 3.5 }));
            s.notices.clone()
        };
        if list.is_empty() {
            return;
        }
        let mut goto = None;
        egui::Area::new(egui::Id::new("messages")).anchor(egui::Align2::CENTER_BOTTOM, [0.0, -44.0]).order(egui::Order::Tooltip).show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                for n in list.iter().rev().take(3).rev() {
                    let (fill, line) = if n.error { (Color32::from_rgb(110, 40, 28), crate::look::RED) } else { (Color32::from_rgb(24, 62, 104), Color32::from_rgb(130, 196, 255)) };
                    let r = egui::Frame::new()
                        .fill(fill)
                        .stroke(egui::Stroke::new(1.0_f32, line))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(16, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(620.0);
                            ui.add(egui::Label::new(RichText::new(&n.text).color(Color32::WHITE).size(15.0)).selectable(false));
                        })
                        .response
                        .interact(Sense::click());
                    if n.doc.is_some() && r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        goto = n.doc;
                    }
                }
            });
        });
        if let Some(id) = goto {
            self.open_doc(id);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }

    // ------------------------------------------------------------------ grid

    fn grid(&mut self, ui: &mut egui::Ui) {
        if self.docs.is_empty() {
            ui.centered_and_justified(|ui| {
                if self.search.is_empty() && self.type_filter.is_empty() {
                    ui.label(RichText::new("Drop documents here: PDFs, Word files, scans, photos…").size(18.0).color(crate::look::SOFT));
                } else {
                    ui.label(RichText::new("Nothing matches.").size(18.0).color(crate::look::SOFT));
                }
            });
            return;
        }
        let tw = self.eng.cfg().thumb_size.clamp(90.0, 320.0);
        let (w, h) = (tw + 16.0, tw * 1.3 + 68.0);
        let mut clicked = None;
        let mut delete = None;
        let docs = std::mem::take(&mut self.docs);
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(10.0, 12.0);
                for d in &docs {
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), Sense::click());
                    if !ui.is_rect_visible(rect) {
                        continue;
                    }
                    let key = format!("t{}", d.file_hash);
                    if self.asked.insert(key.clone()) {
                        self.eng.want_thumb(d);
                    }
                    let p = ui.painter_at(rect);
                    let vis = ui.visuals();
                    if resp.hovered() {
                        p.rect_filled(rect, 6.0, vis.widgets.hovered.weak_bg_fill);
                    }
                    let area = egui::Rect::from_min_size(rect.min + egui::vec2(8.0, 8.0), egui::vec2(tw, tw * 1.3));
                    match self.textures.get(&key) {
                        Some(t) => {
                            let s = t.size_vec2();
                            let k = (area.width() / s.x).min(area.height() / s.y);
                            let r = egui::Rect::from_center_size(egui::pos2(area.center().x, area.max.y - s.y * k / 2.0), s * k);
                            p.rect_filled(r.expand(1.0), 2.0, Color32::from_gray(120));
                            p.image(t.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                        }
                        None => {
                            p.rect_filled(area.shrink2(egui::vec2(tw * 0.12, 0.0)), 3.0, vis.faint_bg_color);
                        }
                    }
                    let font = egui::FontId::proportional(13.0);
                    let mut job = egui::text::LayoutJob::simple(d.title.clone(), font, vis.text_color(), w - 12.0);
                    job.wrap.max_rows = 2;
                    job.wrap.overflow_character = Some('…');
                    job.halign = egui::Align::Center;
                    let g = ui.fonts(|f| f.layout_job(job));
                    p.galley(egui::pos2(rect.center().x, area.max.y + 6.0), g, vis.text_color());
                    let sub = if d.doc_date.is_empty() { d.doc_type.clone() } else { format!("{} · {}", d.doc_type, d.doc_date) };
                    p.text(egui::pos2(rect.center().x, rect.max.y - 4.0), egui::Align2::CENTER_BOTTOM, sub, egui::FontId::proportional(12.0), crate::look::SOFT);
                    let resp = if d.summary.is_empty() { resp } else { resp.on_hover_text(&d.summary) };
                    if resp.clicked() {
                        clicked = Some(d.id);
                    }
                    resp.context_menu(|ui| {
                        if ui.button("Open").clicked() {
                            clicked = Some(d.id);
                            ui.close_menu();
                        }
                        if ui.button("Delete…").clicked() {
                            delete = Some((d.id, d.title.clone()));
                            ui.close_menu();
                        }
                    });
                }
            });
        });
        self.docs = docs;
        if let Some(id) = clicked {
            self.open_doc(id);
        }
        if delete.is_some() {
            self.confirm_remove = delete;
        }
    }

    // ------------------------------------------------------------------ viewer

    fn viewer(&mut self, ui: &mut egui::Ui, doc: Doc) {
        let today = chrono::Local::now().date_naive();
        let file = self.eng.file_of(&doc);
        egui::Frame::group(ui.style()).fill(ui.visuals().faint_bg_color).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.heading(&doc.title);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(crate::os::SHOW).clicked() {
                        crate::os::reveal(&file);
                    }
                    if ui.button("Delete…").clicked() {
                        self.confirm_remove = Some((doc.id, doc.title.clone()));
                    }
                    if ui.button("Edit").clicked() {
                        self.start_edit(&doc);
                    }
                });
            });
            if !doc.summary.is_empty() {
                ui.label(&doc.summary);
            }
            ui.add_space(4.0);
            ui.columns(2, |cols| {
                egui::Grid::new("meta1").num_columns(2).spacing([12.0, 4.0]).show(&mut cols[0], |ui| {
                    let mut row = |k: &str, v: &str| {
                        if !v.is_empty() {
                            crate::look::soft(ui, k);
                            ui.label(v);
                            ui.end_row();
                        }
                    };
                    row("Type", &doc.doc_type);
                    row("Date", &doc.doc_date);
                    row("From", &doc.issuer);
                    row("Expires", &doc.expires_on);
                    row("Tags", &doc.tags_text());
                    row("Keep", &retention::describe(&doc, &self.rules, today));
                });
                egui::Grid::new("meta2").num_columns(2).spacing([12.0, 4.0]).show(&mut cols[1], |ui| {
                    for f in &doc.facts {
                        crate::look::soft(ui, &f.label);
                        ui.label(&f.value);
                        ui.end_row();
                    }
                    crate::look::soft(ui, "File");
                    ui.label(&doc.stored_path);
                    ui.end_row();
                    crate::look::soft(ui, "Added");
                    ui.label(doc.added_day());
                    ui.end_row();
                    if !doc.ai_done {
                        crate::look::soft(ui, "AI");
                        ui.label("Not filed by the AI yet (Edit > Ask AI Again)");
                        ui.end_row();
                    }
                });
            });
            if !doc.notes.is_empty() {
                ui.add_space(2.0);
                ui.label(RichText::new(&doc.notes).italics());
            }
        });
        ui.add_space(6.0);
        let count = self.page_counts.get(&doc.file_hash).copied();
        // Clicking the picture opens the document itself (in Preview, Word...).
        let mut open = false;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            match count {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Getting the preview ready…");
                        open |= ui.link("Open the document").clicked();
                    });
                }
                Some(n) => {
                    let maxw = ui.available_width().min(950.0);
                    for i in 0..n {
                        match self.textures.get(&format!("p{}:{i}", doc.file_hash)) {
                            Some(t) => {
                                let s = t.size_vec2();
                                let size = s * (maxw.min(s.x) / s.x); // never blown up past its own size
                                ui.vertical_centered(|ui| {
                                    let r = ui.add(egui::Image::new((t.id(), size)).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
                                    if r.hovered() {
                                        ui.painter().rect_stroke(r.rect, 0.0, egui::Stroke::new(3.0_f32, ui.visuals().hyperlink_color), egui::StrokeKind::Outside);
                                    }
                                    open |= r.clicked();
                                });
                                ui.add_space(8.0);
                            }
                            None => {
                                ui.spinner();
                            }
                        }
                    }
                    let only_picture = !crate::extract::is_pdf(&file) && !crate::extract::is_image(&file);
                    if n == 0 {
                        crate::look::soft(ui, "No picture of this document (is the library folder available?). Its text:");
                        open |= ui.link("Open the document").clicked();
                    } else if !crate::extract::is_image(&file) {
                        ui.vertical_centered(|ui| crate::look::soft(ui, "First page. Click it to open the whole document."));
                    }
                    if !doc.body.is_empty() {
                        egui::CollapsingHeader::new("Text").default_open(n == 0 || only_picture).show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(&doc.body).monospace()).selectable(true));
                        });
                    }
                }
            }
        });
        if open {
            if let Err(e) = crate::os::open(&file) {
                self.eng.notice(format!("Couldn't open the document: {e}"), None, true);
            }
        }
    }

    // ------------------------------------------------------------------ edit

    /// The crop box for a document that's already filed.
    fn crop_filed(&mut self, ctx: &egui::Context, c: &mut EditCrop, turned: u32, id: i64) {
        let mut open = true;
        let n = c.pages.len();
        egui::Window::new("Crop").id(egui::Id::new("crop-filed")).open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).order(egui::Order::Foreground).show(ctx, |ui| {
            let screen = ctx.screen_rect().size();
            let space = Vec2::new((screen.x - 80.0).min(900.0), (screen.y - 170.0).max(240.0));
            let Some(p) = c.pages.get_mut(c.at) else {
                ui.add_sized(space, egui::Spinner::new());
                return;
            };
            let key = format!("scan:filed:{id}:{}", p.file.display());
            if c.asked.insert(c.at) {
                self.textures.remove(&key);
                self.eng.want_large(&p.file, key.clone());
            }
            let turn = (p.turn + turned) % 360;
            match self.textures.get(&key) {
                Some(t) => {
                    c.view.show(ui, space, t, p.size, turn, p.dpi as f64, &mut p.area);
                }
                None => {
                    ui.add_sized(space, egui::Spinner::new());
                }
            }
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("OK").strong()).min_size(Vec2::new(90.0, 28.0))).clicked() {
                    c.open = false;
                }
                if ui.button("Auto").on_hover_text("Find the edges of the paper").clicked() {
                    p.area = crate::engine::paper_on(&p.file);
                    if p.area.is_none() {
                        self.eng.notice("Couldn't tell where the paper ends. Drag a box around it.", None, false);
                    }
                }
                if ui.button("Whole Page").on_hover_text("Don't crop this page").clicked() {
                    p.area = None;
                }
                match &p.area {
                    Some(b) => {
                        let mm = |px: f64| px * 25.4 / p.dpi as f64;
                        let (w, h) = if turn % 180 == 90 { (b.h, b.w) } else { (b.w, b.h) };
                        ui.label(format!("{:.0} × {:.0} mm", mm(w), mm(h)));
                    }
                    None => {
                        ui.label("Drag a box around what to keep.");
                    }
                }
                if n > 1 {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add_enabled(c.at + 1 < n, egui::Button::new("▶")).clicked() {
                            c.at += 1;
                        }
                        ui.label(format!("Page {} of {n}", c.at + 1));
                        if ui.add_enabled(c.at > 0, egui::Button::new("◀")).clicked() {
                            c.at -= 1;
                        }
                    });
                }
            });
        });
        if !open {
            c.open = false;
        }
    }

    fn edit_window(&mut self, ctx: &egui::Context) {
        let Some(mut e) = self.edit.take() else { return };
        let mut keep = true;
        let mut save = false;
        let mut again = false;
        let mut remove = false;
        let type_rule = retention::rule_for(&self.rules, &e.doc.doc_type).map(retention::rule_words).unwrap_or_else(|| "Keep until reviewed".into());
        let file = PathBuf::from(&e.doc.stored_path);
        let can_turn = crate::extract::is_pdf(&file) || crate::extract::is_image(&file);
        let mut start_crop = false;
        let picture = self.textures.get(&format!("p{}:0", e.doc.file_hash)).or_else(|| self.textures.get(&format!("t{}", e.doc.file_hash))).cloned();
        egui::Window::new("Edit Document").collapsible(false).default_width(600.0).show(ctx, |ui| {
            if can_turn {
                ui.horizontal(|ui| {
                    ui.allocate_ui_with_layout(Vec2::splat(130.0), egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                        if let Some(t) = &picture {
                            let s = t.size_vec2();
                            ui.add(egui::Image::new(t).fit_to_exact_size(s * (126.0 / s.max_elem())).rotate((e.turn as f32).to_radians(), Vec2::splat(0.5)));
                        }
                    });
                    ui.vertical(|ui| {
                        if ui.button("⟲ Turn Left").clicked() {
                            e.turn = (e.turn + 270) % 360;
                        }
                        if ui.button("⟳ Turn Right").clicked() {
                            e.turn = (e.turn + 90) % 360;
                        }
                        ui.label("Turns the whole document.");
                        if crate::pages::croppable(&file) {
                            ui.horizontal(|ui| {
                                if ui.button("Crop…").clicked() {
                                    match &mut e.crop {
                                        Some(c) => c.open = true,
                                        None => start_crop = true,
                                    }
                                }
                                if e.crop.as_ref().is_some_and(|c| c.cuts()) {
                                    ui.colored_label(crate::look::ORANGE, "Will be cropped for good when you save.");
                                }
                            });
                        }
                    });
                });
                ui.separator();
            }
            egui::Grid::new("edit").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                ui.label("Title");
                ui.add(egui::TextEdit::singleline(&mut e.doc.title).desired_width(440.0));
                ui.end_row();
                ui.label("Type");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut e.doc.doc_type).desired_width(300.0));
                    egui::ComboBox::from_id_salt("pick-type").selected_text("Pick…").show_ui(ui, |ui| {
                        for (t, _) in &self.types {
                            if ui.selectable_label(false, t).clicked() {
                                e.doc.doc_type = t.clone();
                            }
                        }
                    });
                });
                ui.end_row();
                ui.label("Date");
                ui.add(egui::TextEdit::singleline(&mut e.doc.doc_date).hint_text("YYYY-MM-DD").desired_width(120.0));
                ui.end_row();
                ui.label("From");
                ui.add(egui::TextEdit::singleline(&mut e.doc.issuer).desired_width(440.0));
                ui.end_row();
                ui.label("Expires");
                ui.add(egui::TextEdit::singleline(&mut e.doc.expires_on).hint_text("YYYY-MM-DD").desired_width(120.0));
                ui.end_row();
                ui.label("Tags");
                ui.add(egui::TextEdit::singleline(&mut e.tags).hint_text("comma separated").desired_width(440.0));
                ui.end_row();
                ui.label("Summary");
                ui.add(egui::TextEdit::multiline(&mut e.doc.summary).desired_rows(2).desired_width(440.0));
                ui.end_row();
                ui.label("Details");
                ui.add(egui::TextEdit::multiline(&mut e.facts).hint_text("One per line, e.g. Policy number: 12345").desired_rows(4).desired_width(440.0));
                ui.end_row();
                ui.label("Notes");
                ui.add(egui::TextEdit::multiline(&mut e.doc.notes).desired_rows(3).desired_width(440.0));
                ui.end_row();
                ui.label("Keep");
                ui.vertical(|ui| {
                    ui.radio_value(&mut e.ret_mode, String::new(), format!("Type's rule: {type_rule}"));
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut e.ret_mode, "years".to_string(), "Years after the document date:");
                        ui.add(egui::DragValue::new(&mut e.ret_years).range(1..=99));
                    });
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut e.ret_mode, "until".to_string(), "Until");
                        ui.add(egui::TextEdit::singleline(&mut e.ret_until).hint_text("YYYY-MM-DD").desired_width(110.0));
                    });
                    ui.radio_value(&mut e.ret_mode, "forever".to_string(), "Forever");
                    ui.radio_value(&mut e.ret_mode, "review".to_string(), "Until I review it");
                });
                ui.end_row();
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Save").strong()).clicked() {
                    save = true;
                }
                if ui.button("Cancel").clicked() {
                    keep = false;
                }
                if ui.button("Ask AI Again").on_hover_text("Re-file from the document's text (keeps notes and the Keep setting)").clicked() {
                    again = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Delete…").clicked() {
                        remove = true;
                    }
                });
            });
        });
        if save {
            let mut d = e.doc.clone();
            d.doc_date = crate::ai::clean_date(&d.doc_date);
            d.expires_on = crate::ai::clean_date(&d.expires_on);
            d.tags = e.tags.split(',').map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()).collect();
            d.facts = e
                .facts
                .lines()
                .filter_map(|l| l.split_once(':').map(|(a, b)| Fact { label: a.trim().into(), value: b.trim().into() }))
                .filter(|f| !f.label.is_empty() && !f.value.is_empty())
                .collect();
            d.retention = match e.ret_mode.as_str() {
                "years" => format!("years:{}", e.ret_years),
                "until" if !crate::ai::clean_date(&e.ret_until).is_empty() => format!("until:{}", crate::ai::clean_date(&e.ret_until)),
                "forever" => "forever".into(),
                "review" => "review".into(),
                _ => String::new(),
            };
            match self.eng.save(&d) {
                Ok(()) => {
                    keep = false;
                    let cut = e.crop.take_if(|c| c.cuts()).map(|c| c.pages);
                    if let Some(pages) = cut {
                        let (eng, id, turn) = (self.eng.clone(), d.id, e.turn);
                        self.eng.rt.spawn(async move {
                            if let Err(x) = eng.crop_document(id, pages, turn).await {
                                eng.notice(format!("Couldn't crop the document: {x:#}"), Some(id), true);
                            }
                        });
                    } else if e.turn != 0 {
                        self.eng.turn_document(d.id, e.turn);
                    }
                }
                Err(err) => self.message = Some(format!("Couldn't save: {err:#}")),
            }
        }
        if start_crop {
            let slot: Arc<Mutex<Option<Result<Vec<crate::pages::Page>, String>>>> = Default::default();
            let (s2, c2, f, id) = (slot.clone(), ctx.clone(), self.eng.file_of(&e.doc), e.doc.id);
            self.eng.rt.spawn_blocking(move || {
                let got = crate::pages::take_apart(&f, &crate::engine::crop_dir(id)).map(|mut v| {
                    // Start from the edges it can find itself.
                    v.iter_mut().for_each(|p| p.area = crate::engine::paper_on(&p.file));
                    v
                });
                *s2.lock().unwrap() = Some(got.map_err(|e| format!("{e:#}")));
                c2.request_repaint();
            });
            e.crop = Some(EditCrop { pages: vec![], at: 0, view: Default::default(), open: true, loading: slot, asked: Default::default() });
        }
        if let Some(c) = &mut e.crop {
            if let Some(got) = c.loading.lock().unwrap().take() {
                match got {
                    Ok(p) => c.pages = p,
                    Err(x) => {
                        self.eng.notice(x, None, true);
                        c.open = false;
                    }
                }
            }
            if c.pages.is_empty() && !c.open {
                e.crop = None;
            }
        }
        if let Some(c) = e.crop.as_mut().filter(|c| c.open) {
            self.crop_filed(ctx, c, e.turn, e.doc.id);
        }
        if again {
            self.eng.rerun(e.doc.id);
            keep = false;
        }
        if remove {
            self.confirm_remove = Some((e.doc.id, e.doc.title.clone()));
            keep = false;
        }
        if keep {
            self.edit = Some(e);
        } else if e.crop.is_some() {
            // Not used after all: no copies of the pages left behind.
            let _ = std::fs::remove_dir_all(crate::engine::crop_dir(e.doc.id));
        }
    }

    fn confirm_window(&mut self, ctx: &egui::Context) {
        let Some((id, title)) = self.confirm_remove.clone() else { return };
        egui::Window::new("Delete Document").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
            ui.label(format!("Delete \"{title}\"?\nIts file goes to the {} and its details are deleted.", crate::os::TRASH));
            ui.horizontal(|ui| {
                if ui.button("Delete").clicked() {
                    if let Err(e) = self.eng.remove(id) {
                        self.message = Some(format!("{e:#}"));
                    } else if self.open.as_ref().is_some_and(|o| o.id == id) {
                        self.open = None;
                    }
                    self.confirm_remove = None;
                }
                if ui.button("Cancel").clicked() {
                    self.confirm_remove = None;
                }
            });
        });
    }

    // ------------------------------------------------------------------ review

    fn review_window(&mut self, ctx: &egui::Context) {
        if !self.review {
            return;
        }
        let mut open = true;
        let mut action: Option<(i64, &str)> = None;
        egui::Window::new("Review").open(&mut open).default_width(640.0).show(ctx, |ui| {
            if self.due.is_empty() {
                ui.label("Nothing is due. Documents show up here when their retention period is up; nothing is ever removed without you.");
                return;
            }
            ui.label(format!("These documents have been kept as long as their rule says. Dispose moves the file to the {}.", crate::os::TRASH));
            ui.separator();
            egui::ScrollArea::vertical().max_height(480.0).show(ui, |ui| {
                egui::Grid::new("due").num_columns(4).striped(true).spacing([12.0, 6.0]).show(ui, |ui| {
                    for (d, when) in &self.due {
                        ui.label(&d.title);
                        crate::look::soft(ui, &d.doc_type);
                        crate::look::soft(ui, format!("due {when}"));
                        ui.horizontal(|ui| {
                            if ui.small_button("Open").clicked() {
                                action = Some((d.id, "open"));
                            }
                            if ui.small_button("Keep 1 More Year").clicked() {
                                action = Some((d.id, "keep"));
                            }
                            if ui.small_button("Dispose").clicked() {
                                action = Some((d.id, "dispose"));
                            }
                        });
                        ui.end_row();
                    }
                });
            });
        });
        self.review = open;
        if let Some((id, what)) = action {
            match what {
                "open" => self.open_doc(id),
                "keep" => {
                    if let Ok(Some(mut d)) = self.eng.db(|db| db.get(id)) {
                        let next = chrono::Local::now().date_naive() + chrono::Months::new(12);
                        d.retention = format!("until:{next}");
                        let _ = self.eng.save(&d);
                    }
                }
                _ => {
                    if let Err(e) = self.eng.remove(id) {
                        self.message = Some(format!("{e:#}"));
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------ settings

    fn settings_window(&mut self, ctx: &egui::Context) {
        let Some(mut s) = self.settings.take() else { return };
        let mut keep = true;
        let mut save = false;
        let mut pick: Option<&'static str> = None;
        egui::Window::new("Settings").collapsible(false).min_width(660.0).default_width(660.0).show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height((ctx.screen_rect().height() - 220.0).max(200.0)).show(ui, |ui| {
                ui.heading("Where things are kept");
                ui.horizontal(|ui| {
                    ui.add_sized([96.0, 20.0], egui::Label::new("Library folder"));
                    ui.add(egui::TextEdit::singleline(&mut s.cfg.library_dir).desired_width(420.0));
                    if ui.button("Choose…").clicked() {
                        pick = Some("library");
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_sized([96.0, 20.0], egui::Label::new("Database file"));
                    ui.add(egui::TextEdit::singleline(&mut s.cfg.database_path).desired_width(420.0));
                    if ui.button("Choose…").clicked() {
                        pick = Some("database");
                    }
                });
                ui.horizontal(|ui| {
                    ui.add_sized([96.0, 20.0], egui::Label::new("Inbox folder"));
                    ui.add(egui::TextEdit::singleline(&mut s.cfg.inbox_dir).hint_text("none").desired_width(420.0));
                    if ui.button("Choose…").clicked() {
                        pick = Some("inbox");
                    }
                });
                crate::look::soft(ui, "Anything saved in the inbox folder (by a scanner, say) is filed automatically and moved out, while DocBox is open.");
                ui.horizontal(|ui| {
                    ui.add_sized([96.0, 20.0], egui::Label::new("Scanner"));
                    ui.add(egui::TextEdit::singleline(&mut s.cfg.scanner_address).hint_text("found automatically (or type its address, like 192.168.0.52)").desired_width(420.0));
                });
                ui.checkbox(&mut s.cfg.move_on_add, "Move added files into the library (otherwise they're copied, and the original stays where it was)");
                crate::look::soft(ui, "Files go in the library folder, one folder per year added. A new database file name moves your database there; an existing DocBox database is opened instead.");
                crate::look::soft(ui, format!("A copy of the database is kept in the library folder as \"{}\" (saved a few seconds after any change, and on quit).", crate::engine::BACKUP_NAME));
                if let Some(m) = &s.db_moved_to {
                    ui.label(m);
                }
                ui.add_space(8.0);
                ui.heading("AI");
                let cur = crate::setup::CHOICES.iter().find(|c| c.0 == s.cfg.ai_provider).map(|c| c.1).unwrap_or("Pick one");
                egui::ComboBox::from_id_salt("provider").selected_text(cur).width(300.0).show_ui(ui, |ui| {
                    for (k, n, _) in crate::setup::CHOICES {
                        ui.selectable_value(&mut s.cfg.ai_provider, k.to_string(), n);
                    }
                });
                crate::look::soft(ui, crate::setup::about(&s.cfg.ai_provider));
                let provider = s.cfg.ai_provider.clone();
                egui::Grid::new("ai").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                    match provider.as_str() {
                        "ollama" => {
                            ui.label("Address");
                            ui.add(egui::TextEdit::singleline(&mut s.cfg.ollama_url).desired_width(300.0));
                            ui.end_row();
                            ui.label("Model");
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut s.cfg.model).desired_width(220.0));
                                let models = s.models.lock().unwrap().clone();
                                if !models.is_empty() {
                                    egui::ComboBox::from_id_salt("models").selected_text("Installed…").show_ui(ui, |ui| {
                                        for m in models {
                                            if ui.selectable_label(s.cfg.model == m, &m).clicked() {
                                                s.cfg.model = m;
                                            }
                                        }
                                    });
                                }
                            });
                            ui.end_row();
                        }
                        p => {
                            if p == "local" {
                                ui.label("Address");
                                ui.add(egui::TextEdit::singleline(&mut s.cfg.local_url).desired_width(300.0));
                                ui.end_row();
                            }
                            let saved = match p {
                                "gemini" => s.cfg.gemini_key_saved,
                                "claude" => s.cfg.claude_key_saved,
                                "openai" => s.cfg.openai_key_saved,
                                _ => s.cfg.local_key_saved,
                            };
                            ui.label("API key");
                            ui.horizontal(|ui| {
                                let k = s.keys.entry(KEY_NAMES.iter().find(|n| **n == p).copied().unwrap_or("local")).or_default();
                                ui.add(egui::TextEdit::singleline(k).password(!s.show_key).hint_text(if saved { format!("saved in {}", crate::os::KEYS) } else { String::new() }).desired_width(260.0));
                                if ui.button(if s.show_key { "Hide" } else { "Show" }).clicked() {
                                    s.show_key = !s.show_key;
                                }
                            });
                            ui.end_row();
                            ui.label("Model");
                            let m = match p {
                                "gemini" => &mut s.cfg.gemini_model,
                                "claude" => &mut s.cfg.claude_model,
                                "openai" => &mut s.cfg.openai_model,
                                _ => &mut s.cfg.local_model,
                            };
                            ui.add(egui::TextEdit::singleline(m).hint_text("blank = pick automatically").desired_width(260.0));
                            ui.end_row();
                        }
                    }
                });
                ui.checkbox(&mut s.cfg.ai_reads_images, "Let the AI read pictures when text recognition finds no text");
                ui.add_space(8.0);
                ui.heading("Retention");
                crate::look::soft(ui, "How long each type of document is kept before it shows up in Review. Each document can override this in Edit. Types without a rule are kept until reviewed.");
                let mut drop_rule = None;
                egui::Grid::new("rules").num_columns(4).striped(true).spacing([8.0, 4.0]).show(ui, |ui| {
                    for (i, r) in s.rules.iter_mut().enumerate() {
                        ui.label(&r.doc_type);
                        egui::ComboBox::from_id_salt(("mode", i)).width(190.0).selected_text(match r.mode.as_str() {
                            "years" => "Years after document date",
                            "after_expiry" => "Years after it expires",
                            "forever" => "Forever",
                            _ => "Until reviewed",
                        }).show_ui(ui, |ui| {
                            ui.selectable_value(&mut r.mode, "years".to_string(), "Years after document date");
                            ui.selectable_value(&mut r.mode, "after_expiry".to_string(), "Years after it expires");
                            ui.selectable_value(&mut r.mode, "forever".to_string(), "Forever");
                            ui.selectable_value(&mut r.mode, "review".to_string(), "Until reviewed");
                        });
                        if r.mode == "years" || r.mode == "after_expiry" {
                            ui.add(egui::DragValue::new(&mut r.years).range(0..=99).suffix(" yr"));
                        } else {
                            ui.label("");
                        }
                        if ui.small_button("×").on_hover_text("Delete this rule").clicked() {
                            drop_rule = Some(i);
                        }
                        ui.end_row();
                    }
                });
                if let Some(i) = drop_rule {
                    s.rules.remove(i);
                }
                // Types in use without a rule, one click to add.
                let missing: Vec<String> = self.types.iter().filter(|(t, n)| *n > 0 && !s.rules.iter().any(|r| r.doc_type.eq_ignore_ascii_case(t))).map(|(t, _)| t.clone()).collect();
                if !missing.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        crate::look::soft(ui, "Types with no rule:");
                        for t in missing {
                            if ui.small_button(format!("+ {t}")).clicked() {
                                s.rules.push(Rule { doc_type: t, mode: "years".into(), years: 7 });
                            }
                        }
                    });
                }
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut s.new_rule).hint_text("Another type").desired_width(200.0));
                    if ui.button("Add Rule").clicked() && !s.new_rule.trim().is_empty() {
                        s.rules.push(Rule { doc_type: s.new_rule.trim().to_string(), mode: "years".into(), years: 7 });
                        s.new_rule.clear();
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(RichText::new("Save").strong()).clicked() {
                    save = true;
                }
                if ui.button("Cancel").clicked() {
                    keep = false;
                }
            });
        });
        if let Some(what) = pick {
            self.ask_files(ctx, what);
        }
        if save {
            match self.apply_settings(&mut s) {
                Ok(()) => keep = false,
                Err(e) => self.message = Some(format!("{e:#}")),
            }
        }
        if keep {
            self.settings = Some(s);
        }
    }

    fn apply_settings(&mut self, s: &mut Settings) -> anyhow::Result<()> {
        let old = self.eng.cfg();
        // Picking an AI in Settings counts as setting it up.
        s.cfg.ai_set_up = true;
        self.setup = None;
        // Keys go to the Keychain; only "saved" flags go in the settings file.
        for (name, key) in &s.keys {
            if key.trim().is_empty() {
                continue;
            }
            crate::secrets::set(name, key)?;
            match *name {
                "gemini" => s.cfg.gemini_key_saved = true,
                "claude" => s.cfg.claude_key_saved = true,
                "openai" => s.cfg.openai_key_saved = true,
                _ => s.cfg.local_key_saved = true,
            }
        }
        if s.cfg.database_path != old.database_path {
            let new = PathBuf::from(&s.cfg.database_path);
            if !new.exists() {
                // A new name: move the current database there (a copy; the old file stays as it was).
                if let Some(dir) = new.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                self.eng.db(|d| d.copy_to(&new))?;
            }
            self.eng.reopen(&new)?;
        }
        // Rules: replace the set.
        let old_rules = self.eng.rules();
        self.eng.db(|d| {
            for r in &old_rules {
                if !s.rules.iter().any(|n| n.doc_type.eq_ignore_ascii_case(&r.doc_type)) {
                    d.delete_rule(&r.doc_type)?;
                }
            }
            for r in &s.rules {
                d.set_rule(r)?;
            }
            Ok(())
        })?;
        s.cfg.save()?;
        *self.eng.cfg.write().unwrap() = s.cfg.clone();
        self.eng.changed();
        self.eng.settings_changed();
        Ok(())
    }
}

impl App {
    /// Documents with an expiry date from 30 days ago to 60 days ahead, soonest first.
    fn expiring_docs(&self, today: chrono::NaiveDate) -> Vec<(Doc, i64)> {
        let mut v: Vec<(Doc, i64)> = self
            .all
            .iter()
            .filter_map(|d| days_until(&d.expires_on, today).filter(|n| (-30..=60).contains(n)).map(|n| (d.clone(), n)))
            .collect();
        v.sort_by_key(|(_, n)| *n);
        v
    }

    fn expiring_window(&mut self, ctx: &egui::Context) {
        if !self.expiring {
            return;
        }
        let today = chrono::Local::now().date_naive();
        let list = self.expiring_docs(today);
        let mut open = true;
        let mut goto = None;
        egui::Window::new("Expiring").open(&mut open).default_width(600.0).show(ctx, |ui| {
            if list.is_empty() {
                ui.label("Nothing expires in the next 60 days.");
                return;
            }
            egui::Grid::new("exp").num_columns(4).striped(true).spacing([12.0, 6.0]).show(ui, |ui| {
                for (d, n) in &list {
                    ui.label(&d.title);
                    crate::look::soft(ui, &d.doc_type);
                    let when = match *n {
                        0 => "today".to_string(),
                        1 => "tomorrow".to_string(),
                        n if n > 0 => format!("in {n} days ({})", d.expires_on),
                        n => format!("expired {} days ago", -n),
                    };
                    if *n < 0 {
                        crate::look::soft(ui, when);
                    } else if *n <= 14 {
                        ui.colored_label(crate::look::ORANGE, when);
                    } else {
                        ui.label(when);
                    }
                    if ui.small_button("Open").clicked() {
                        goto = Some(d.id);
                    }
                    ui.end_row();
                }
            });
        });
        self.expiring = open;
        if let Some(id) = goto {
            self.open_doc(id);
        }
    }

    fn ask_window(&mut self, ctx: &egui::Context) {
        let Some(mut a) = self.ask.take() else { return };
        let mut open = true;
        let mut goto = None;
        let mut go = false;
        egui::Window::new("Ask DocBox").open(&mut open).default_width(560.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut a.question).hint_text("e.g. When does the car insurance renew?").desired_width(420.0));
                if a.focus {
                    r.request_focus();
                    a.focus = false;
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.add_enabled(!a.busy, egui::Button::new("Ask")).clicked() || enter) && !a.question.trim().is_empty() && !a.busy {
                    go = true;
                }
            });
            if a.busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Looking through your documents…");
                });
            }
            let got = a.result.lock().unwrap().clone();
            if let Some(res) = got {
                a.busy = false;
                ui.separator();
                crate::look::soft(ui, &a.asked);
                match res {
                    Ok((answer, docs)) => {
                        ui.label(RichText::new(answer).size(15.0));
                        if !docs.is_empty() {
                            ui.add_space(4.0);
                            crate::look::soft(ui, "From:");
                            for d in docs {
                                if ui.link(format!("{}  ({})", d.title, d.doc_type)).clicked() {
                                    goto = Some(d.id);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        ui.colored_label(crate::look::ORANGE, e);
                    }
                }
            }
        });
        if go {
            a.busy = true;
            a.asked = a.question.trim().to_string();
            *a.result.lock().unwrap() = None;
            let (eng, q, slot, c) = (self.eng.clone(), a.asked.clone(), a.result.clone(), ctx.clone());
            self.eng.rt.spawn(async move {
                let r = eng.ask(&q).await.map_err(|e| format!("Couldn't answer: {e:#}"));
                *slot.lock().unwrap() = Some(r);
                c.request_repaint();
            });
        }
        if let Some(id) = goto {
            self.open_doc(id);
        }
        if open {
            self.ask = Some(a);
        }
    }
}

impl eframe::App for App {
    /// On quit: save a copy of the database next to the documents.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.eng.backup();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.take_pictures(ctx);
        self.take_picked();
        self.reload();

        // Drag and drop: anything dropped on the window is added.
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        let option = ctx.input(|i| i.modifiers.alt);
        if !dropped.is_empty() {
            if option {
                self.eng.add_combined(dropped);
            } else {
                self.eng.add_paths(dropped);
            }
        }
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());

        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) && self.edit.is_none() && self.settings.is_none() && self.open.is_some() {
            self.open = None;
        }

        self.toolbar(ctx);
        egui::TopBottomPanel::bottom("footer").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let total = self.eng.db(|d| d.count()).unwrap_or(0);
                if self.docs.len() as i64 == total {
                    crate::look::soft(ui, format!("{total} document{}", if total == 1 { "" } else { "s" }));
                } else {
                    crate::look::soft(ui, format!("{} of {total} document{}", self.docs.len(), if total == 1 { "" } else { "s" }));
                }
                crate::look::soft(ui, "·");
                crate::look::soft(ui, self.eng.status.lock().unwrap().ai.clone());
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            match self.open.clone() {
                Some(d) => self.viewer(ui, d),
                None => self.grid(ui),
            }
            if hovering {
                let r = ui.max_rect();
                ui.painter().rect_filled(r, 8.0, Color32::from_black_alpha(140));
                let text = if option { "Drop to put the pictures together as one document" } else { "Drop to add to DocBox" };
                ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(26.0), Color32::WHITE);
                ui.painter().text(
                    r.center() + egui::vec2(0.0, 34.0),
                    egui::Align2::CENTER_CENTER,
                    if option { "" } else { "Hold Option to make several pictures one document" },
                    egui::FontId::proportional(15.0),
                    Color32::from_gray(210),
                );
            }
        });
        self.edit_window(ctx);
        self.confirm_window(ctx);
        self.review_window(ctx);
        self.expiring_window(ctx);
        self.ask_window(ctx);
        if let Some(mut w) = self.scan.take() {
            if w.show(ctx, &self.eng, &self.textures) {
                self.scan = Some(w);
            } else {
                self.textures.retain(|k, _| !k.starts_with("scan:"));
            }
        }
        self.settings_window(ctx);
        self.setup_window(ctx);
        self.update_window(ctx);
        self.messages(ctx);
        if let Some(m) = self.message.clone() {
            egui::Window::new("DocBox").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).show(ctx, |ui| {
                ui.label(&m);
                if ui.button("OK").clicked() {
                    self.message = None;
                }
            });
        }
        // Keep the status line moving while work is going on.
        if !self.eng.status.lock().unwrap().working.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}
