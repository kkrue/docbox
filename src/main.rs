//! DocBox: a simple document manager for Mac and Windows. Drop in a PDF, Word file,
//! scan or photo; it's read, filed by the AI (type, date, tags...), copied into
//! the library folder (one folder per year added) and made searchable.

// No console window beside the app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod ai;
mod cloud;
mod config;
mod crop;
mod db;
mod dialogs;
mod engine;
mod extract;
mod gui;
#[cfg_attr(windows, path = "helper_win.rs")]
mod helper;
mod look;
mod model;
#[cfg(any(windows, test))]
mod office;
mod os;
mod pages;
mod retention;
mod scan_window;
mod scanner;
mod secrets;
mod setup;
mod update;

use eframe::egui;
use std::sync::atomic::Ordering;

fn main() {
    update::clean_up();
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or("");
    // Command line, for testing and scripting:
    //   docbox --extract FILE...   print the text DocBox reads from each file
    //   docbox --add FILE...       add files and wait until they're filed
    //   docbox --search WORDS      list matching documents
    //   docbox --due               documents due for review
    //   docbox --scanners          scanners found on the network
    //   docbox --scan [--gray] [--a4] [--dpi N] [--to FILE.pdf|FILE.jpg]
    //                              scan the page on the glass and file it (or just save it, with --to)
    //   docbox --check-keychain    is the password store usable?
    match cmd {
        "--check-keychain" => {
            println!("{}", secrets::self_test());
            return;
        }
        "--extract" => {
            for p in &args[2..] {
                let (t, how) = extract::text(std::path::Path::new(p));
                println!("===== {p} ({how:?})\n{t}");
            }
            return;
        }
        "--add" | "--search" | "--due" | "--ask" | "--combine" | "--backup" | "--watch" | "--scanners" | "--scan" | "--turn" | "--delete" | "--connect" | "--crop" | "--update" => std::process::exit(match cli(&args) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("error: {e:#}");
                1
            }
        }),
        _ => {}
    }

    // Only one copy at a time.
    let lock = std::fs::File::options().create(true).truncate(false).write(true).open(config::data_dir().join("docbox.lock"));
    // Started by an update: the old copy may still be closing.
    let patient = std::env::var_os("DOCBOX_RESTART").is_some();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(if patient { 20 } else { 0 });
    let got = |f: &std::fs::File| loop {
        if f.try_lock().is_ok() {
            return true;
        }
        if std::time::Instant::now() >= until {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    let Some(_lock) = lock.ok().filter(got) else {
        fatal("DocBox is already running.");
        return;
    };

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().worker_threads(4).build().expect("tokio runtime");
    let cfg = config::Config::load();
    let db = match db::Db::open(std::path::Path::new(&cfg.database_path), &config::data_dir().join("backups")) {
        Ok(db) => db,
        Err(e) => {
            fatal(&format!("Couldn't open the DocBox database.\n\n{e:#}\n\nDatabase: {}\nSettings folder: {}", cfg.database_path, config::data_dir().display()));
            return;
        }
    };
    let eng = engine::Engine::new(cfg, db, rt.handle().clone());
    engine::Engine::clear_old_page_cache();
    eng.start_worker();
    eng.start_watchers();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DocBox")
            .with_app_id("docbox")
            .with_inner_size([1200.0, 820.0])
            .with_min_inner_size([760.0, 520.0])
            .with_drag_and_drop(true)
            .with_icon(std::sync::Arc::new(app_icon())),
        persist_window: true,
        ..Default::default()
    };
    if let Err(e) = eframe::run_native("DocBox", options, Box::new(move |cc| Ok(Box::new(gui::App::new(cc, eng))))) {
        fatal(&format!("DocBox couldn't open its window: {e}"));
    }
    drop(rt);
}

fn cli(args: &[String]) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let cfg = config::Config::load();
    let db = db::Db::open(std::path::Path::new(&cfg.database_path), &config::data_dir().join("backups"))?;
    let eng = engine::Engine::new(cfg, db, rt.handle().clone());
    let show = |d: &model::Doc| println!("{:>4}  {:<12} {:<22} {}  [{}]  {}", d.id, d.doc_date, d.doc_type, d.title, d.tags_text(), d.stored_path);
    match args[1].as_str() {
        "--add" => {
            let before = eng.generation.load(Ordering::SeqCst);
            rt.block_on(eng.check_ai());
            println!("{}", eng.status.lock().unwrap().ai);
            eng.start_worker();
            eng.add_paths(args[2..].iter().map(std::path::PathBuf::from).collect());
            // Wait for the queue to empty.
            std::thread::sleep(std::time::Duration::from_millis(300));
            loop {
                let s = eng.status.lock().unwrap().clone();
                if s.stalled {
                    anyhow::bail!("{}", s.working);
                }
                if s.working.is_empty() && s.waiting == 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            for n in eng.status.lock().unwrap().notices.iter() {
                println!("{}{}", if n.error { "! " } else { "" }, n.text);
            }
            let _ = before;
            for d in eng.db(|d| d.search("", "", "added"))?.iter().take(args.len() - 2) {
                let full = eng.db(|db| db.get(d.id))?.unwrap();
                show(&full);
                println!("      issuer: {} | expires: {} | summary: {}", full.issuer, full.expires_on, full.summary);
                for f in &full.facts {
                    println!("      {}: {}", f.label, f.value);
                }
            }
        }
        "--search" => {
            for d in eng.db(|d| d.search(&args[2..].join(" "), "", "added"))? {
                show(&d);
            }
        }
        "--ask" => {
            let (answer, docs) = rt.block_on(eng.ask(&args[2..].join(" ")))?;
            println!("{answer}");
            for d in &docs {
                show(d);
            }
        }
        // docbox --watch SECONDS: run the inbox and library watchers for a while (testing).
        "--watch" => {
            eng.start_worker();
            eng.start_watchers();
            std::thread::sleep(std::time::Duration::from_secs(args.get(2).and_then(|a| a.parse().ok()).unwrap_or(30)));
            for n in eng.status.lock().unwrap().notices.iter() {
                println!("{}{}", if n.error { "! " } else { "" }, n.text);
            }
        }
        // docbox --delete ID: delete a document, its file to the Trash (testing).
        "--delete" => {
            eng.remove(args.get(2).and_then(|a| a.parse().ok()).ok_or_else(|| anyhow::anyhow!("--delete ID"))?)?;
            println!("deleted");
        }
        // docbox --update: install a newer release now, without asking (testing).
        "--update" => match eng.rt.block_on(update::check())? {
            Some(rel) => {
                eng.rt.block_on(update::install(&rel))?;
                println!("updated to {}", rel.version);
            }
            None => println!("no newer version than {}", update::VERSION),
        },
        // docbox --connect: reconnect the library's share, as the Connect button does (testing).
        "--connect" => {
            eng.connect_library(true);
            while eng.status.lock().unwrap().connecting {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            println!("library {}", if eng.cfg().library_ok() { "available" } else { "NOT available" });
            for n in eng.status.lock().unwrap().notices.iter() {
                println!("! {}", n.text);
            }
        }
        "--backup" => {
            eng.backup()?;
            println!("saved {}", eng.cfg().library().join(engine::BACKUP_NAME).display());
        }
        "--combine" => {
            eng.start_worker();
            eng.add_combined(args[2..].iter().map(std::path::PathBuf::from).collect());
            std::thread::sleep(std::time::Duration::from_millis(300));
            loop {
                let s = eng.status.lock().unwrap().clone();
                if s.stalled {
                    anyhow::bail!("{}", s.working);
                }
                if s.working.is_empty() && s.waiting == 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            for n in eng.status.lock().unwrap().notices.iter() {
                println!("{}{}", if n.error { "! " } else { "" }, n.text);
            }
        }
        // docbox --crop ID: cut a filed scan to the paper found on each page (testing).
        "--crop" => {
            let id = args.get(2).and_then(|a| a.parse().ok()).ok_or_else(|| anyhow::anyhow!("--crop ID"))?;
            let doc = eng.db(|d| d.get(id))?.ok_or_else(|| anyhow::anyhow!("no such document"))?;
            let mut pages = pages::take_apart(&eng.file_of(&doc), &engine::crop_dir(id))?;
            for p in &mut pages {
                p.area = engine::paper_on(&p.file);
                println!("{:?}", p);
            }
            rt.block_on(eng.crop_document(id, pages, 0))?;
            show(&eng.db(|d| d.get(id))?.unwrap());
        }
        // docbox --turn ID DEGREES: turn a filed document clockwise (testing).
        "--turn" => {
            let n = |i: usize| args.get(i).and_then(|a| a.parse::<i64>().ok()).ok_or_else(|| anyhow::anyhow!("--turn ID DEGREES"));
            eng.turn_document(n(2)?, n(3)? as u32);
            std::thread::sleep(std::time::Duration::from_secs(5));
            for n in eng.status.lock().unwrap().notices.iter() {
                println!("{}{}", if n.error { "! " } else { "" }, n.text);
            }
        }
        "--scanners" => {
            for s in scanner::find()? {
                println!("{}  {}", s.name, s.url);
            }
        }
        "--scan" => {
            let has = |f: &str| args.iter().any(|a| a == f);
            let val = |f: &str| args.iter().position(|a| a == f).and_then(|i| args.get(i + 1)).cloned();
            let cfg = eng.cfg();
            let o = scanner::Opts {
                dpi: val("--dpi").and_then(|v| v.parse().ok()).unwrap_or(300),
                color: !has("--gray"),
                a4: has("--a4"),
            };
            let url = if cfg.scanner_address.trim().is_empty() {
                scanner::find()?.first().map(|s| s.url.clone()).ok_or_else(|| anyhow::anyhow!("no scanner found"))?
            } else {
                scanner::address(&cfg.scanner_address)
            };
            let page = std::env::temp_dir().join(format!("docbox-scan-{}.jpg", std::process::id()));
            rt.block_on(async {
                let caps = scanner::caps(&url).await?;
                scanner::scan_page(&url, &caps, &o, &page).await
            })?;
            let i = scanner::jpeg_info(&std::fs::read(&page)?)?;
            println!("scanned {} x {} at {} dpi", i.w, i.h, i.dpi);
            match val("--to") {
                Some(to) if to.to_lowercase().ends_with(".pdf") => {
                    scanner::write_pdf(std::path::Path::new(&to), &[(page.clone(), helper::orient(&page), None)])?;
                    std::fs::remove_file(&page)?;
                }
                Some(to) => {
                    std::fs::copy(&page, &to)?;
                    std::fs::remove_file(&page)?;
                }
                None => {
                    // Same disk as the waiting pages, so filing can simply move it.
                    let waiting = engine::new_page_file();
                    std::fs::copy(&page, &waiting)?;
                    std::fs::remove_file(&page)?;
                    engine::set_page_turn(&waiting, helper::orient(&waiting));
                    engine::set_page_box(&waiting, engine::paper_on(&waiting).as_ref());
                    eng.start_worker();
                    eng.file_scan(vec![waiting])?;
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    loop {
                        let s = eng.status.lock().unwrap().clone();
                        if s.stalled {
                            anyhow::bail!("{} (the scan is kept)", s.working);
                        }
                        if s.working.is_empty() && s.waiting == 0 {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(300));
                    }
                    for n in eng.status.lock().unwrap().notices.iter() {
                        println!("{}{}", if n.error { "! " } else { "" }, n.text);
                    }
                }
            }
        }
        "--due" => {
            let rules = eng.rules();
            let today = chrono::Local::now().date_naive();
            for d in eng.db(|d| d.all())? {
                if retention::due(&d, &rules).is_some_and(|x| x <= today) {
                    show(&d);
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// The Dock icon while the window is open (otherwise the window library shows its own "e").
fn app_icon() -> egui::IconData {
    let img = image::load_from_memory(include_bytes!("../packaging/icon-1024.png"))
        .map(|i| i.resize(512, 512, image::imageops::FilterType::Lanczos3).to_rgba8());
    match img {
        Ok(i) => egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() },
        Err(_) => egui::IconData::default(),
    }
}

/// A message box for problems before the window opens.
fn fatal(msg: &str) {
    eprintln!("{msg}");
    let _ = rfd::MessageDialog::new().set_title("DocBox").set_description(msg).set_level(rfd::MessageLevel::Error).show();
}
