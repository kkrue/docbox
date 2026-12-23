//! The Scan window: put a page on the glass, Scan Page, repeat, Done. The
//! pages become one PDF, filed like anything else. Pages wait in the app's
//! data folder until Done, so they survive quitting or a crash.

use eframe::egui::{self, RichText, Vec2};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::engine::{self, Engine};
use crate::scanner::{self, Caps, Opts, Scanner};

enum Msg {
    Found(Vec<Scanner>),
    Ready(Caps),
    /// A page, and which one it replaces (for Redo).
    Page(PathBuf, Option<PathBuf>),
    Failed(String),
    /// The paper found on a page (Auto).
    Paper(PathBuf, Option<flatterscan::PageBox>),
}

#[derive(PartialEq, Clone, Copy)]
enum Busy {
    No,
    Finding,
    Scanning,
}

pub struct ScanWindow {
    list: Vec<Scanner>,
    pick: usize,
    caps: Option<Caps>,
    busy: Busy,
    error: Option<String>,
    pages: Vec<PathBuf>,
    asked: std::collections::HashSet<String>,
    confirm: bool,
    /// The page open in the crop window.
    crop: Option<Crop>,
    inbox: Arc<Mutex<Vec<Msg>>>,
}

struct Crop {
    page: PathBuf,
    view: crate::crop::CropView,
    area: Option<flatterscan::PageBox>,
    size: (u32, u32),
    dpi: f64,
    /// Auto found nothing sure.
    unsure: bool,
    /// Auto is looking; anything done by hand meanwhile wins.
    looking: bool,
}

fn large_key(p: &std::path::Path) -> String {
    format!("scan:large:{}", p.display())
}

/// Its picture as currently turned and cropped.
fn texture_key(p: &std::path::Path) -> String {
    let b = engine::page_box(p).map(|b| format!("{:.0},{:.0},{:.0},{:.0},{:.4}", b.x, b.y, b.w, b.h, b.angle)).unwrap_or_default();
    format!("scan:{}:{b}:{}", engine::page_turn(p), p.display())
}

impl ScanWindow {
    pub fn new(eng: &Arc<Engine>) -> Self {
        let mut w = Self {
            list: vec![],
            pick: 0,
            caps: None,
            busy: Busy::No,
            error: None,
            pages: engine::waiting_pages(),
            asked: Default::default(),
            confirm: false,
            crop: None,
            inbox: Default::default(),
        };
        w.find(eng);
        w
    }

    fn send(eng: &Engine, inbox: &Mutex<Vec<Msg>>, m: Msg) {
        inbox.lock().unwrap().push(m);
        eng.repaint();
    }

    fn find(&mut self, eng: &Arc<Engine>) {
        self.busy = Busy::Finding;
        self.error = None;
        self.caps = None;
        let (e, inbox) = (eng.clone(), self.inbox.clone());
        eng.rt.spawn(async move {
            let typed = e.cfg().scanner_address;
            let list = if typed.trim().is_empty() {
                tokio::task::spawn_blocking(scanner::find).await.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| format!("{e:#}")))
            } else {
                Ok(vec![Scanner { name: typed.trim().to_string(), url: scanner::address(&typed) }])
            };
            match list {
                Ok(l) if l.is_empty() => Self::send(&e, &inbox, Msg::Failed("No scanner found. Is it on, and on the same network as this computer? If it is, you can type its address in Settings.".into())),
                Ok(l) => Self::send(&e, &inbox, Msg::Found(l)),
                Err(x) => Self::send(&e, &inbox, Msg::Failed(x)),
            }
        });
    }

    /// Ask the chosen scanner what it can do.
    fn check(&mut self, eng: &Arc<Engine>) {
        self.busy = Busy::Finding;
        self.error = None;
        self.caps = None;
        let (e, inbox, url) = (eng.clone(), self.inbox.clone(), self.list[self.pick].url.clone());
        eng.rt.spawn(async move {
            let m = match scanner::caps(&url).await {
                Ok(c) => Msg::Ready(c),
                Err(x) => Msg::Failed(format!("{x:#}")),
            };
            Self::send(&e, &inbox, m);
        });
    }

    fn scan(&mut self, eng: &Arc<Engine>, instead_of: Option<PathBuf>) {
        let (Some(caps), Some(s)) = (self.caps.clone(), self.list.get(self.pick)) else { return };
        self.busy = Busy::Scanning;
        self.error = None;
        let cfg = eng.cfg();
        let o = Opts { dpi: cfg.scan_dpi, color: cfg.scan_color, a4: cfg.scan_a4 };
        let (e, inbox, url) = (eng.clone(), self.inbox.clone(), s.url.clone());
        eng.rt.spawn(async move {
            let out = engine::new_page_file();
            let m = match scanner::scan_page(&url, &caps, &o, &out).await {
                Ok(()) => {
                    // Turn it upright (a page often only fits the glass sideways).
                    let o2 = out.clone();
                    let (turn, area) = tokio::task::spawn_blocking(move || (crate::helper::orient(&o2), engine::paper_on(&o2))).await.unwrap_or((0, None));
                    engine::set_page_turn(&out, turn);
                    engine::set_page_box(&out, area.as_ref());
                    // Some scanners quietly use another resolution; say so rather than hide it.
                    let got = std::fs::read(&out).ok().and_then(|d| scanner::jpeg_info(&d).ok()).map(|i| i.dpi).unwrap_or(o.dpi);
                    if got.abs_diff(o.dpi) > 5 && caps.dpis.contains(&o.dpi) {
                        Self::send(&e, &inbox, Msg::Failed(format!("The scanner sent this page at {got} dpi instead of {}.", o.dpi)));
                    }
                    Msg::Page(out, instead_of)
                }
                Err(x) => Msg::Failed(format!("{x:#}")),
            };
            Self::send(&e, &inbox, m);
        });
    }

    fn take(&mut self, eng: &Arc<Engine>) {
        let got = std::mem::take(&mut *self.inbox.lock().unwrap());
        for m in got {
            let m = match m {
                Msg::Paper(p, b) => {
                    if let Some(c) = self.crop.as_mut().filter(|c| c.page == p && c.looking) {
                        c.looking = false;
                        c.unsure = b.is_none();
                        if b.is_some() {
                            c.area = b;
                            engine::set_page_box(&p, b.as_ref());
                        }
                    }
                    continue;
                }
                m => m,
            };
            self.busy = Busy::No;
            match m {
                Msg::Found(l) => {
                    self.list = l;
                    self.pick = 0;
                    self.check(eng);
                }
                Msg::Ready(c) => self.caps = Some(c),
                Msg::Page(p, instead_of) => match instead_of.and_then(|old| self.pages.iter().position(|x| *x == old)) {
                    Some(i) => {
                        engine::remove_page(&self.pages[i]);
                        self.pages[i] = p;
                    }
                    None => self.pages.push(p),
                },
                Msg::Failed(e) => self.error = Some(e),
                Msg::Paper(..) => {}
            }
        }
        // Small pictures of pages that don't have one yet.
        for p in &self.pages {
            let key = texture_key(p);
            if self.asked.insert(key.clone()) {
                eng.want_scan(p, key);
            }
        }
    }

    /// One page, large, with the crop box. Changes count at once; the cut itself is made on Done.
    fn crop_window(&mut self, ctx: &egui::Context, eng: &Arc<Engine>, textures: &std::collections::HashMap<String, egui::TextureHandle>) {
        let Some(mut c) = self.crop.take() else { return };
        let Some(n) = self.pages.iter().position(|p| *p == c.page) else { return };
        let mut open = true;
        let (mut auto, mut ready) = (false, false);
        egui::Window::new(format!("Crop Page {}", n + 1)).id(egui::Id::new("crop")).open(&mut open).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).order(egui::Order::Foreground).show(ctx, |ui| {
            let screen = ctx.screen_rect().size();
            let space = Vec2::new((screen.x - 80.0).min(900.0), (screen.y - 170.0).max(240.0));
            match textures.get(&large_key(&c.page)) {
                Some(t) => {
                    if c.view.show(ui, space, t, c.size, engine::page_turn(&c.page), c.dpi, &mut c.area) {
                        (c.unsure, c.looking) = (false, false);
                        engine::set_page_box(&c.page, c.area.as_ref());
                    }
                }
                None => {
                    ui.add_sized(space, egui::Spinner::new());
                }
            }
            ui.horizontal(|ui| {
                ready = ui.add(egui::Button::new(RichText::new("OK").strong()).min_size(Vec2::new(90.0, 28.0))).clicked();
                auto = ui.button("Auto").on_hover_text("Find the edges of the paper").clicked();
                if ui.button("Whole Page").on_hover_text("Don't crop this page").clicked() {
                    c.area = None;
                    (c.unsure, c.looking) = (false, false);
                    engine::set_page_box(&c.page, None);
                }
                if c.unsure {
                    ui.label("Couldn't tell where the paper ends. Drag a box around it.");
                } else if let Some(b) = &c.area {
                    let mm = |px: f64| px * 25.4 / c.dpi;
                    let (w, h) = if engine::page_turn(&c.page) % 180 == 90 { (b.h, b.w) } else { (b.w, b.h) };
                    ui.label(format!("{:.0} × {:.0} mm", mm(w), mm(h)));
                } else {
                    ui.label("Drag a box around what to keep.");
                }
            });
        });
        if auto {
            c.looking = true;
            let (e, inbox, p) = (eng.clone(), self.inbox.clone(), c.page.clone());
            eng.rt.spawn_blocking(move || {
                let b = engine::paper_on(&p);
                Self::send(&e, &inbox, Msg::Paper(p, b));
            });
        }
        if open && !ready && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.crop = Some(c);
        }
    }

    /// Draw it. False = close the window.
    pub fn show(&mut self, ctx: &egui::Context, eng: &Arc<Engine>, textures: &std::collections::HashMap<String, egui::TextureHandle>) -> bool {
        self.take(eng);
        let mut open = true;
        let mut keep = true;
        let ready = self.caps.is_some() && self.busy == Busy::No;
        let (mut scan, mut done, mut retry, mut redo, mut delete, mut switch, mut turn, mut crop) = (false, false, false, None, None, None, None, None);
        egui::Window::new("Scan").open(&mut open).collapsible(false).default_width(620.0).min_width(520.0).show(ctx, |ui| {
            // Which scanner.
            ui.horizontal(|ui| {
                match (&self.caps, self.busy) {
                    (_, Busy::Finding) => {
                        ui.spinner();
                        ui.label("Looking for the scanner…");
                    }
                    (Some(c), _) if self.list.len() < 2 => {
                        ui.label(&c.name);
                    }
                    (None, _) if self.list.len() < 2 => {
                        ui.label("No scanner");
                    }
                    _ => {
                        egui::ComboBox::from_id_salt("scanner").selected_text(&self.list[self.pick].name).width(280.0).show_ui(ui, |ui| {
                            for (i, s) in self.list.iter().enumerate() {
                                if ui.selectable_label(i == self.pick, &s.name).clicked() && i != self.pick {
                                    switch = Some(i);
                                }
                            }
                        });
                    }
                }
            });
            if let Some(e) = &self.error {
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(RichText::new(e).color(crate::look::ORANGE)).wrap());
                });
                if self.caps.is_none() && self.busy == Busy::No && ui.button("Look Again").clicked() {
                    retry = true;
                }
            }
            ui.separator();
            // The pages so far.
            egui::ScrollArea::vertical().max_height((ctx.screen_rect().height() - 330.0).max(210.0)).min_scrolled_height(210.0).show(ui, |ui| {
                ui.set_min_height(210.0);
                ui.set_min_width(ui.available_width());
                if self.pages.is_empty() && self.busy != Busy::Scanning {
                    ui.add_space(80.0);
                    ui.vertical_centered(|ui| ui.label(RichText::new("Put a page face down on the glass, then click Scan Page.").size(16.0)));
                    return;
                }
                ui.horizontal_wrapped(|ui| {
                    for (i, p) in self.pages.iter().enumerate() {
                        ui.allocate_ui(Vec2::new(204.0, 226.0), |ui| {
                            ui.vertical(|ui| {
                                ui.set_width(204.0);
                                match textures.get(&texture_key(p)) {
                                    Some(t) => {
                                        // Fitted into a square, so a page keeps its shape whichever way it's turned.
                                        let s = t.size_vec2();
                                        let fit = s * (160.0 / s.max_elem());
                                        ui.allocate_ui_with_layout(Vec2::splat(160.0), egui::Layout::centered_and_justified(egui::Direction::TopDown), |ui| {
                                            let r = ui.add(egui::Image::new(t).fit_to_exact_size(fit).sense(egui::Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand);
                                            if r.on_hover_text("Click to crop").clicked() {
                                                crop = Some(p.clone());
                                            }
                                        });
                                    }
                                    None => {
                                        ui.add_sized([160.0, 160.0], egui::Spinner::new());
                                    }
                                }
                                ui.horizontal(|ui| {
                                    ui.label(format!("Page {}", i + 1));
                                    let free = self.busy != Busy::Scanning;
                                    if ui.add_enabled(free, egui::Button::new("⟲").small()).on_hover_text("Turn left").clicked() {
                                        turn = Some((i, 270));
                                    }
                                    if ui.add_enabled(free, egui::Button::new("⟳").small()).on_hover_text("Turn right").clicked() {
                                        turn = Some((i, 90));
                                    }
                                    if ui.add_enabled(ready, egui::Button::new("Redo").small()).on_hover_text("Scan this page again").clicked() {
                                        redo = Some(p.clone());
                                    }
                                    if ui.add_enabled(self.busy != Busy::Scanning, egui::Button::new("×").small()).on_hover_text("Delete this page").clicked() {
                                        delete = Some(i);
                                    }
                                });
                            });
                        });
                    }
                    if self.busy == Busy::Scanning {
                        ui.allocate_ui(Vec2::new(204.0, 226.0), |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(60.0);
                                ui.spinner();
                                let warming = eng.status.lock().unwrap().warming;
                                ui.label(if warming { "Scanning, and getting text recognition ready (up to a minute)…" } else { "Scanning…" });
                            });
                        });
                    }
                });
            });
            ui.separator();
            // Settings: paper up front, the rest under More; all remembered.
            let mut cfg = eng.cfg();
            let before = cfg.clone();
            ui.horizontal(|ui| {
                ui.label("Paper");
                egui::ComboBox::from_id_salt("paper").selected_text(if cfg.scan_a4 { "A4" } else { "Letter" }).width(80.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut cfg.scan_a4, false, "Letter");
                    ui.selectable_value(&mut cfg.scan_a4, true, "A4");
                });
                ui.label(format!("{}, {} dpi", if cfg.scan_color { "Color" } else { "Grayscale" }, cfg.scan_dpi));
            });
            egui::CollapsingHeader::new("More").id_salt("scan-more").show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.radio_value(&mut cfg.scan_color, true, "Color");
                    ui.radio_value(&mut cfg.scan_color, false, "Grayscale");
                    ui.add_space(12.0);
                    ui.label("Resolution");
                    let dpis = self.caps.as_ref().map(|c| c.dpis.clone()).unwrap_or_else(|| vec![cfg.scan_dpi]);
                    egui::ComboBox::from_id_salt("dpi").selected_text(format!("{} dpi", cfg.scan_dpi)).width(90.0).show_ui(ui, |ui| {
                        for d in dpis {
                            ui.selectable_value(&mut cfg.scan_dpi, d, format!("{d} dpi"));
                        }
                    });
                });
            });
            if cfg != before {
                let mut c = eng.cfg.write().unwrap();
                (c.scan_a4, c.scan_color, c.scan_dpi) = (cfg.scan_a4, cfg.scan_color, cfg.scan_dpi);
                let _ = c.save();
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let label = if self.pages.is_empty() { "Scan Page" } else { "Scan Next Page" };
                if ui.add_enabled(ready, egui::Button::new(RichText::new(label).strong()).min_size(Vec2::new(130.0, 30.0))).clicked() {
                    scan = true;
                }
                let n = self.pages.len();
                let label = match n {
                    0 | 1 => "Done".to_string(),
                    n => format!("Done ({n} pages)"),
                };
                if ui
                    .add_enabled(n > 0 && self.busy != Busy::Scanning, egui::Button::new(label).min_size(Vec2::new(110.0, 30.0)))
                    .on_hover_text("Put the pages together as one PDF and file it")
                    .clicked()
                {
                    done = true;
                }
            });
        });
        if let Some(i) = switch {
            self.pick = i;
            self.check(eng);
        }
        if retry {
            self.find(eng);
        }
        if scan {
            self.scan(eng, None);
        }
        if let Some(p) = redo {
            self.scan(eng, Some(p));
        }
        if let Some(i) = delete {
            engine::remove_page(&self.pages.remove(i));
        }
        if let Some(p) = crop {
            if let Some(i) = std::fs::read(&p).ok().and_then(|d| scanner::jpeg_info(&d).ok()) {
                if self.asked.insert(large_key(&p)) {
                    eng.want_large(&p, large_key(&p));
                }
                self.crop = Some(Crop { area: engine::page_box(&p), page: p, view: Default::default(), size: (i.w, i.h), dpi: i.dpi as f64, unsure: false, looking: false });
            }
        }
        self.crop_window(ctx, eng, textures);
        if let Some((i, by)) = turn {
            let p = &self.pages[i];
            engine::set_page_turn(p, (engine::page_turn(p) + by) % 360);
        }
        if done {
            match eng.file_scan(std::mem::take(&mut self.pages)) {
                Ok(()) => keep = false,
                Err(e) => {
                    self.pages = engine::waiting_pages();
                    self.error = Some(format!("{e:#}"));
                }
            }
        }
        // Closing: straight away with nothing to lose, otherwise ask.
        if !open {
            if self.pages.is_empty() && self.busy != Busy::Scanning {
                keep = false;
            } else if self.busy != Busy::Scanning {
                self.confirm = true;
            }
        }
        if self.confirm {
            egui::Window::new("Pages Not Filed Yet").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO).order(egui::Order::Foreground).show(ctx, |ui| {
                let n = self.pages.len();
                ui.label(if n == 1 { "You have a scanned page that isn't filed yet.".to_string() } else { format!("You have {n} scanned pages that aren't filed yet.") });
                ui.horizontal(|ui| {
                    if ui.button("Go Back").clicked() {
                        self.confirm = false;
                    }
                    if ui.button("Throw Away").clicked() {
                        for p in self.pages.drain(..) {
                            engine::remove_page(&p);
                        }
                        self.confirm = false;
                        keep = false;
                    }
                });
            });
        }
        keep
    }
}
