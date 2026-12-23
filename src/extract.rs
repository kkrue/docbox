//! Getting the words out of a document, whatever it is.
//!   PDF with a text layer -> its text; scanned PDF -> Vision OCR
//!   photo/scan (JPEG, PNG, HEIC, TIFF...) -> Vision OCR
//!   Word, RTF, OpenDocument, HTML -> macOS textutil (office.rs on Windows)
//!   text, Markdown, CSV... -> as is

use anyhow::Result;
use std::path::Path;

pub const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "heic", "heif", "tif", "tiff", "gif", "bmp", "webp"];
const TEXTUTIL_EXTS: &[&str] = &["doc", "docx", "rtf", "rtfd", "odt", "html", "htm", "webarchive", "wordml"];
const PLAIN_EXTS: &[&str] = &["txt", "text", "md", "markdown", "csv", "tsv", "log", "json", "xml", "eml"];

pub fn ext(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase()
}

pub fn is_image(path: &Path) -> bool {
    IMAGE_EXTS.contains(&ext(path).as_str())
}

pub fn is_pdf(path: &Path) -> bool {
    ext(path) == "pdf"
}

/// How the text was found, for the record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum How {
    Text,
    Ocr,
    None,
}

/// The document's text ("" if none could be found), and how.
pub fn text(path: &Path) -> (String, How) {
    let e = ext(path);
    let got: Result<(String, How)> = (|| {
        if e == "pdf" {
            let t = crate::helper::pdf_text(path).unwrap_or_default();
            // A scan has no text layer (or only a stamp or two): read the pages instead.
            if meaningful(&t) {
                return Ok((t, How::Text));
            }
            return Ok((crate::helper::ocr(path)?, How::Ocr));
        }
        if IMAGE_EXTS.contains(&e.as_str()) {
            return Ok((crate::helper::ocr(path)?, How::Ocr));
        }
        if TEXTUTIL_EXTS.contains(&e.as_str()) {
            #[cfg(windows)]
            return Ok((crate::office::text(&e, &std::fs::read(path)?)?, How::Text));
            #[cfg(not(windows))]
            {
            let out = std::process::Command::new("/usr/bin/textutil").args(["-convert", "txt", "-stdout"]).arg(path).output()?;
            return Ok((String::from_utf8_lossy(&out.stdout).into_owned(), How::Text));
            }
        }
        if PLAIN_EXTS.contains(&e.as_str()) || e.is_empty() {
            let b = std::fs::read(path)?;
            return Ok((String::from_utf8_lossy(&b).into_owned(), How::Text));
        }
        Ok((String::new(), How::None))
    })();
    match got {
        Ok((t, h)) => {
            let t = tidy(&t);
            if t.is_empty() { (t, How::None) } else { (t, h) }
        }
        Err(err) => {
            eprintln!("couldn't read text from {}: {err:#}", path.display());
            (String::new(), How::None)
        }
    }
}

/// Enough real words to count as a text layer.
fn meaningful(t: &str) -> bool {
    t.split_whitespace().filter(|w| w.chars().filter(|c| c.is_alphabetic()).count() >= 2).count() >= 15
}

/// Trim lines, drop odd characters, collapse runs of blank lines.
pub fn tidy(s: &str) -> String {
    let mut out = String::new();
    let mut blanks = 0;
    for line in s.lines() {
        let l: String = line.chars().filter(|c| !matches!(c, '\u{fffc}' | '\u{feff}' | '\u{0}')).collect();
        let l = l.trim_end();
        if l.trim().is_empty() {
            blanks += 1;
            if blanks > 1 {
                continue;
            }
        } else {
            blanks = 0;
        }
        out.push_str(l);
        out.push('\n');
    }
    out.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tidy_collapses() {
        assert_eq!(tidy("\u{fffc}\n a  \n\n\n\nb\n"), "a\n\nb");
        assert!(!meaningful("Page 1"));
    }
}
