//! What things are called on this system, and opening files with it.

use anyhow::Result;
use std::path::Path;

#[cfg(windows)]
mod names {
    pub const TRASH: &str = "Recycle Bin";
    pub const SHOW: &str = "Show in File Explorer";
    pub const KEYS: &str = "Windows Credential Manager";
    pub const ALT: &str = "Alt";
}
#[cfg(not(windows))]
mod names {
    pub const TRASH: &str = "Trash";
    pub const SHOW: &str = "Show in Finder";
    pub const KEYS: &str = "the Keychain";
    pub const ALT: &str = "Option";
}
pub use names::*;

/// Open a document in its own program.
#[cfg(windows)]
pub fn open(file: &Path) -> Result<()> {
    use windows::core::{w, HSTRING};
    use windows::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    let f = HSTRING::from(file.to_string_lossy().replace('/', "\\"));
    // SAFETY: the strings outlive the call.
    let r = unsafe { ShellExecuteW(None, w!("open"), &f, None, None, SW_SHOWNORMAL) };
    match r.0 as usize {
        n if n > 32 => Ok(()),
        31 => anyhow::bail!("no program on this PC opens that kind of file"),
        n => anyhow::bail!("Windows couldn't open it (error {n})"),
    }
}

#[cfg(not(windows))]
pub fn open(file: &Path) -> Result<()> {
    std::process::Command::new("open").arg(file).spawn()?;
    Ok(())
}

/// Show a file in its folder.
#[cfg(windows)]
pub fn reveal(file: &Path) {
    use std::os::windows::process::CommandExt;
    let f = file.to_string_lossy().replace('/', "\\");
    let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{f}\"")).spawn();
}

#[cfg(not(windows))]
pub fn reveal(file: &Path) {
    let _ = std::process::Command::new("open").arg("-R").arg(file).spawn();
}
