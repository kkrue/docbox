//! Runs docbox-helper (helper/main.swift), which does the jobs Apple's
//! frameworks do best: PDF text, Vision text recognition, Quick Look
//! thumbnails, page pictures, and the Trash.

use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Next to the app's own program (inside DocBox.app), or in ./build while developing.
pub fn path() -> PathBuf {
    if let Some(p) = std::env::var_os("DOCBOX_HELPER") {
        return PathBuf::from(p);
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let beside = exe.with_file_name("docbox-helper");
    if beside.exists() {
        return beside;
    }
    // target/release/docbox -> build/docbox-helper
    for up in exe.ancestors().skip(1).take(4) {
        let p = up.join("build").join("docbox-helper");
        if p.exists() {
            return p;
        }
    }
    beside
}

fn run(args: &[&std::ffi::OsStr]) -> Result<String> {
    let out = Command::new(path()).args(args).output().with_context(|| format!("couldn't start {}", path().display()))?;
    if !out.status.success() {
        bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn pdf_text(file: &Path) -> Result<String> {
    run(&["text".as_ref(), file.as_os_str()])
}

pub fn ocr(file: &Path) -> Result<String> {
    run(&["ocr".as_ref(), file.as_os_str()])
}

/// How far (0, 90, 180, 270 clockwise) to turn a scanned page so its text is upright.
pub fn orient(file: &Path) -> u32 {
    run(&["orient".as_ref(), file.as_os_str()]).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)
}

/// A copy of a PDF or picture marked as turned clockwise; its contents aren't touched.
pub fn turn(file: &Path, out: &Path, deg: u32) -> Result<()> {
    run(&["turn".as_ref(), file.as_os_str(), out.as_os_str(), deg.to_string().as_ref()]).map(|_| ())
}

/// Get the Mac's text recognition ready (quick once macOS has prepared it for this copy of the app).
pub fn warmup() -> Result<String> {
    run(&["warmup".as_ref()])
}

pub fn thumb(file: &Path, out: &Path, px: u32) -> Result<()> {
    run(&["thumb".as_ref(), file.as_os_str(), out.as_os_str(), px.to_string().as_ref()]).map(|_| ())
}

pub fn jpeg(file: &Path, out: &Path, px: u32) -> Result<()> {
    run(&["image".as_ref(), file.as_os_str(), out.as_os_str(), px.to_string().as_ref()]).map(|_| ())
}

/// Pictures -> one PDF, a page each, in the order given.
pub fn combine(out: &Path, pics: &[PathBuf]) -> Result<()> {
    let mut args: Vec<&std::ffi::OsStr> = vec!["combine".as_ref(), out.as_os_str()];
    args.extend(pics.iter().map(|p| p.as_os_str()));
    run(&args).map(|_| ())
}

pub fn trash(file: &Path) -> Result<()> {
    if !file.exists() {
        return Ok(());
    }
    if run(&["trash".as_ref(), file.as_os_str()]).is_ok() {
        return Ok(());
    }
    // Network drives have no Trash: put a copy in this Mac's Trash, then delete the file there.
    let dir = crate::config::cache_dir("tmp").join(format!("trash-{}", chrono::Local::now().timestamp_millis()));
    let done = (|| -> Result<()> {
        std::fs::create_dir_all(&dir)?;
        let copy = dir.join(file.file_name().unwrap_or_default());
        std::fs::copy(file, &copy).context("couldn't copy the file to this Mac")?;
        if std::fs::metadata(&copy)?.len() != std::fs::metadata(file)?.len() {
            bail!("couldn't copy the whole file to this Mac");
        }
        run(&["trash".as_ref(), copy.as_os_str()])?;
        std::fs::remove_file(file).context("couldn't delete the file from the library")
    })();
    let _ = std::fs::remove_dir_all(&dir);
    done
}
