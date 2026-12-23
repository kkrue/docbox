//! For systems without Apple's tools: the words in Word, OpenDocument, RTF and
//! HTML files, turning files, and telling real text from nonsense. (The Word
//! and RTF readers come from Recipe Box.)

#![cfg_attr(not(windows), allow(dead_code))]

use anyhow::{anyhow, bail, Context, Result};
use quick_xml::events::Event;
use std::io::Read;
use std::path::Path;

pub fn text(ext: &str, bytes: &[u8]) -> Result<String> {
    Ok(match ext {
        "docx" => zipped_xml_text(bytes, "word/document.xml", &["w:p", "w:br", "w:cr"], &["w:t"], &["w:tab"])?,
        "odt" => zipped_xml_text(bytes, "content.xml", &["text:p", "text:h", "text:line-break"], &[], &["text:tab", "text:s"])?,
        "html" | "htm" => html_text(&String::from_utf8_lossy(bytes)),
        "rtf" => rtf_text(&String::from_utf8_lossy(bytes)),
        "doc" => doc_text(bytes)?,
        _ => bail!("no reader for .{ext} files"),
    })
}

/// A web page's words, a line per block.
fn html_text(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(i) = rest.find('<') {
        out.push_str(&rest[..i].replace(['\r', '\n'], " "));
        rest = &rest[i..];
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map(|e| &rest[e + 3..]).unwrap_or("");
            continue;
        }
        let Some(e) = rest.find('>') else { rest = ""; break };
        let tag = rest[1..e].split(|c: char| c.is_whitespace() || c == '/').find(|t| !t.is_empty()).unwrap_or("").to_lowercase();
        let opening = !rest.starts_with("</");
        rest = &rest[e + 1..];
        match tag.as_str() {
            "script" | "style" | "head" if opening => {
                let end = format!("</{tag}");
                rest = rest.to_ascii_lowercase().find(&end).map(|p| &rest[p..]).unwrap_or("");
            }
            "p" | "div" | "br" | "li" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "table" | "ul" | "ol" | "section" | "article" => out.push('\n'),
            "td" | "th" => out.push('\t'),
            _ => {}
        }
    }
    out.push_str(rest);
    for (a, b) in [("&nbsp;", " "), ("&lt;", "<"), ("&gt;", ">"), ("&quot;", "\""), ("&#39;", "'"), ("&apos;", "'"), ("&rsquo;", "\u{2019}"), ("&ndash;", "\u{2013}"), ("&mdash;", "\u{2014}"), ("&amp;", "&")] {
        out = out.replace(a, b);
    }
    out.lines().map(|l| l.split(' ').filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n")
}

/// How much this looks like words read the right way up: letters in words that
/// could be real ones, with common short words counting extra.
pub fn reads_well(t: &str) -> f64 {
    const COMMON: &[&str] = &[
        "the", "and", "of", "to", "for", "in", "is", "on", "or", "you", "your", "this", "that", "with", "from", "are", "be", "by", "not", "date", "name", "total", "page", "no", "de", "la", "el", "que",
        "los", "para", "por", "le", "les", "des", "et", "und", "der", "die", "il", "di", "per",
    ];
    t.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .map(|w| {
            let low = w.to_lowercase();
            if COMMON.contains(&low.as_str()) {
                return 6.0;
            }
            let n = w.chars().count();
            let vowels = low.chars().filter(|c| "aeiouyáéíóúàèùâêîôûäöüœæ".contains(*c)).count();
            // Upside-down text is read as odd mixes of capitals, small letters and signs.
            let tidy = w.chars().skip(1).all(char::is_lowercase) || w.chars().all(char::is_uppercase);
            if n >= 3 && w.chars().all(char::is_alphabetic) && tidy && vowels > 0 && vowels < n { n as f64 } else { 0.0 }
        })
        .sum()
}

// ---------------------------------------------------------------- turning

/// Turn a PDF (every page) or picture clockwise. A PDF or JPEG is only marked
/// as turned; its pages and pixels aren't touched.
pub fn turn(file: &Path, out: &Path, deg: u32) -> Result<()> {
    if crate::extract::is_pdf(file) {
        let mut doc = lopdf::Document::load(file).context("couldn't read the PDF")?;
        if doc.is_encrypted() {
            bail!("that PDF is protected and can't be changed");
        }
        for id in doc.get_pages().into_values() {
            // The turn may be set for all pages at once, above this one.
            let mut now = 0;
            let mut at = doc.get_dictionary(id).ok();
            while let Some(d) = at {
                if let Ok(r) = d.get(b"Rotate").and_then(|r| doc.dereference(r)).and_then(|r| r.1.as_i64()) {
                    now = r;
                    break;
                }
                at = d.get(b"Parent").and_then(|p| p.as_reference()).and_then(|p| doc.get_dictionary(p)).ok();
            }
            doc.get_object_mut(id)?.as_dict_mut()?.set("Rotate", (now + deg as i64).rem_euclid(360));
        }
        doc.save(out)?;
        return Ok(());
    }
    let data = std::fs::read(file)?;
    match crate::extract::ext(file).as_str() {
        "jpg" | "jpeg" => std::fs::write(out, turn_jpeg(&data, deg)?)?,
        "png" => {
            let i = image::load_from_memory(&data)?;
            let i = match deg % 360 {
                90 => i.rotate90(),
                180 => i.rotate180(),
                270 => i.rotate270(),
                _ => i,
            };
            i.save_with_format(out, image::ImageFormat::Png)?;
        }
        _ => bail!("that kind of picture can't be turned"),
    }
    Ok(())
}

/// Change (or add) the note in a JPEG that says which way is up.
fn turn_jpeg(d: &[u8], deg: u32) -> Result<Vec<u8>> {
    if !d.starts_with(&[0xff, 0xd8]) {
        bail!("that isn't a JPEG picture");
    }
    let next = |mut o: u16| {
        for _ in 0..deg / 90 % 4 {
            o = match o { 1 => 6, 6 => 3, 3 => 8, 8 => 1, 2 => 7, 7 => 4, 4 => 5, 5 => 2, _ => 6 };
        }
        o
    };
    let mut out = d.to_vec();
    if let Some((at, big)) = orientation_at(d) {
        let old = if big { u16::from_be_bytes([d[at], d[at + 1]]) } else { u16::from_le_bytes([d[at], d[at + 1]]) };
        let new = next(old);
        out[at..at + 2].copy_from_slice(&if big { new.to_be_bytes() } else { new.to_le_bytes() });
        return Ok(out);
    }
    let mut note = b"\xff\xe1\x00\x22Exif\0\0MM\x00\x2a\x00\x00\x00\x08\x00\x01\x01\x12\x00\x03\x00\x00\x00\x01".to_vec();
    note.extend(next(1).to_be_bytes());
    note.extend([0; 6]);
    // After the JFIF header, if there is one: some programs want that first.
    let at = if d.get(2..4) == Some(&[0xff, 0xe0]) { 4 + u16::from_be_bytes([d[4], d[5]]) as usize } else { 2 };
    out.splice(at..at, note);
    Ok(out)
}

/// Where the first camera note (Exif) keeps the orientation, and its byte order.
fn orientation_at(d: &[u8]) -> Option<(usize, bool)> {
    let mut i = 2;
    while d.get(i) == Some(&0xff) && !matches!(d.get(i + 1)?, 0xda | 0xd9) {
        let len = u16::from_be_bytes([*d.get(i + 2)?, *d.get(i + 3)?]) as usize;
        if d[i + 1] == 0xe1 && d.get(i + 4..i + 10) == Some(b"Exif\0\0") {
            let t = i + 10;
            let big = d.get(t..t + 2)? == b"MM";
            let n16 = |p: usize| d.get(p..p + 2).map(|b| if big { u16::from_be_bytes([b[0], b[1]]) } else { u16::from_le_bytes([b[0], b[1]]) });
            let hi = n16(t + if big { 4 } else { 6 })? as usize;
            let lo = n16(t + if big { 6 } else { 4 })? as usize;
            let dir = t + (hi << 16 | lo);
            return (0..n16(dir)? as usize).map(|k| dir + 2 + k * 12).find(|e| n16(*e) == Some(0x112)).map(|e| (e + 8, big)).filter(|(p, _)| d.len() > p + 1);
        }
        i += 2 + len;
    }
    None
}

// ---------------------------------------------------------------- Word, RTF, OpenDocument

/// Old binary Word (.doc, Word 97 to 2003). Text lives in the "WordDocument"
/// stream, located through the piece table (CLX) stored in the table stream.
fn doc_text(bytes: &[u8]) -> Result<String> {
    // Some ".doc" files are really RTF, HTML, or docx with the wrong name.
    if bytes.starts_with(b"{\\rtf") {
        return Ok(rtf_text(&String::from_utf8_lossy(bytes)));
    }
    if bytes.starts_with(b"PK") {
        return zipped_xml_text(bytes, "word/document.xml", &["w:p", "w:br", "w:cr"], &["w:t"], &["w:tab"]);
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]).to_lowercase();
    if head.contains("<html") || head.contains("<!doctype") {
        return Ok(html_text(&String::from_utf8_lossy(bytes)));
    }

    let too_old = || anyhow!("This .doc couldn't be read (it may be from Word 95 or earlier). Open it in Word or Pages and save as .docx or PDF.");
    let mut cf = cfb::CompoundFile::open(std::io::Cursor::new(bytes)).map_err(|_| too_old())?;
    let read = |cf: &mut cfb::CompoundFile<std::io::Cursor<&[u8]>>, name: &str| -> Option<Vec<u8>> {
        let mut v = Vec::new();
        cf.open_stream(name).ok()?.read_to_end(&mut v).ok()?;
        Some(v)
    };
    let wd = read(&mut cf, "/WordDocument").ok_or_else(too_old)?;
    let u16at = |b: &[u8], o: usize| b.get(o..o + 2).map(|x| u16::from_le_bytes([x[0], x[1]]) as usize);
    let u32at = |b: &[u8], o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize);

    match u16at(&wd, 0) {
        Some(0xA5EC) => {}
        Some(0xA5DC) => return word6_text(&wd).ok_or_else(too_old),
        _ => return Err(too_old()),
    }
    if u16at(&wd, 0x0B).map(|f| f & 0x01 != 0).unwrap_or(false) {
        bail!("This .doc is password protected.");
    }
    let flags = u16at(&wd, 0x0A).ok_or_else(too_old)?;
    let table_name = if flags & 0x0200 != 0 { "/1Table" } else { "/0Table" };
    let table = read(&mut cf, table_name).ok_or_else(too_old)?;

    // Walk the FIB to the fcClx/lcbClx pair (entry 33 of FibRgFcLcb97).
    let csw = u16at(&wd, 32).ok_or_else(too_old)?;
    let lw = 32 + 2 + csw * 2;
    let cslw = u16at(&wd, lw).ok_or_else(too_old)?;
    let ccp_text = u32at(&wd, lw + 2 + 3 * 4).ok_or_else(too_old)?;
    let fclcb = lw + 2 + cslw * 4 + 2;
    let fc_clx = u32at(&wd, fclcb + 33 * 8).ok_or_else(too_old)?;
    let lcb_clx = u32at(&wd, fclcb + 33 * 8 + 4).ok_or_else(too_old)?;
    let clx = table.get(fc_clx..fc_clx + lcb_clx).ok_or_else(too_old)?;

    // Skip Prc entries (0x01), find the Pcdt (0x02).
    let mut pos = 0;
    while clx.get(pos) == Some(&0x01) {
        let cb = i16::from_le_bytes([clx[pos + 1], clx[pos + 2]]) as usize;
        pos += 3 + cb;
    }
    if clx.get(pos) != Some(&0x02) { return Err(too_old()); }
    let lcb = u32at(clx, pos + 1).ok_or_else(too_old)?;
    let plc = clx.get(pos + 5..pos + 5 + lcb).ok_or_else(too_old)?;
    let n = (lcb - 4) / 12;

    let mut chars = String::new();
    for k in 0..n {
        let (cp0, cp1) = (u32at(plc, k * 4).unwrap_or(0), u32at(plc, (k + 1) * 4).unwrap_or(0));
        if cp0 >= ccp_text { break; }
        let count = cp1.min(ccp_text).saturating_sub(cp0);
        let pcd = (n + 1) * 4 + k * 8;
        let raw = u32at(plc, pcd + 2).unwrap_or(0);
        if raw & 0x4000_0000 != 0 {
            // 8-bit "compressed" text, Windows-1252.
            let start = (raw & 0x3FFF_FFFF) / 2;
            if let Some(b) = wd.get(start..start + count) {
                chars.extend(b.iter().map(|&c| cp1252(c)));
            }
        } else {
            let start = raw & 0x3FFF_FFFF;
            if let Some(b) = wd.get(start..start + count * 2) {
                let units: Vec<u16> = b.chunks_exact(2).map(|x| u16::from_le_bytes([x[0], x[1]])).collect();
                chars.push_str(&String::from_utf16_lossy(&units));
            }
        }
    }

    Ok(word_controls(&chars))
}

/// Word 6.0 / Word 95. Plain files keep the main text as one 8-bit block
/// between fcMin and fcMac; "fast-saved" (complex) files use a piece table
/// that lives in the WordDocument stream itself.
fn word6_text(wd: &[u8]) -> Option<String> {
    let u16at = |o: usize| wd.get(o..o + 2).map(|x| u16::from_le_bytes([x[0], x[1]]) as usize);
    let u32at = |b: &[u8], o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize);
    let flags = u16at(0x0A)?;
    if flags & 0x0100 != 0 { return None; } // encrypted
    let fc_min = u32at(wd, 0x18)?;
    let fc_mac = u32at(wd, 0x1C)?;
    let ccp_text = u32at(wd, 0x34).filter(|&n| n > 0 && n <= fc_mac.saturating_sub(fc_min)).unwrap_or(fc_mac.saturating_sub(fc_min));
    let mut bytes = Vec::new();
    let complex = flags & 0x0004 != 0;
    if complex {
        let (fc_clx, lcb_clx) = (u32at(wd, 0x160)?, u32at(wd, 0x164)?);
        let clx = wd.get(fc_clx..fc_clx + lcb_clx)?;
        let mut pos = 0;
        while clx.get(pos) == Some(&0x01) {
            pos += 3 + u16::from_le_bytes([*clx.get(pos + 1)?, *clx.get(pos + 2)?]) as usize;
        }
        if clx.get(pos) != Some(&0x02) { return None; }
        let lcb = u32at(clx, pos + 1)?;
        let plc = clx.get(pos + 5..pos + 5 + lcb)?;
        let n = (lcb - 4) / 12;
        for k in 0..n {
            let (cp0, cp1) = (u32at(plc, k * 4)?, u32at(plc, (k + 1) * 4)?);
            if cp0 >= ccp_text { break; }
            let fc = u32at(plc, (n + 1) * 4 + k * 8 + 2)?;
            let count = cp1.min(ccp_text) - cp0;
            bytes.extend_from_slice(wd.get(fc..fc + count)?);
        }
    } else {
        bytes.extend_from_slice(wd.get(fc_min..fc_min + ccp_text)?);
    }
    let raw: String = bytes.iter().map(|&b| cp1252(b)).collect();
    Some(word_controls(&raw))
}

/// Paragraph marks, cell marks and field codes in Word's text stream:
/// keep a field's displayed result, drop its instruction.
fn word_controls(chars: &str) -> String {
    let mut out = String::new();
    let mut hidden = 0usize;
    for c in chars.chars() {
        match c {
            '\u{13}' => hidden += 1,
            '\u{14}' => hidden = hidden.saturating_sub(1),
            '\u{15}' => {}
            _ if hidden > 0 => {}
            '\r' | '\u{0B}' | '\u{0C}' => out.push('\n'),
            '\u{07}' => out.push('\t'),
            '\u{1E}' => out.push('-'),
            '\u{1F}' | '\u{01}' | '\u{08}' | '\u{05}' => {}
            _ => out.push(c),
        }
    }
    out
}

fn cp1252(b: u8) -> char {
    const HI: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ',
    ];
    if (0x80..0xA0).contains(&b) { HI[(b - 0x80) as usize] } else { b as char }
}

/// Generic text pull from an XML document inside a zip (docx, odt).
fn zipped_xml_text(bytes: &[u8], inner: &str, newline_tags: &[&str], text_tags: &[&str], space_tags: &[&str]) -> Result<String> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("not a valid document (zip)")?;
    let mut xml = String::new();
    zip.by_name(inner).with_context(|| format!("missing {inner}"))?.read_to_string(&mut xml)?;

    let mut reader = quick_xml::Reader::from_str(&xml);
    let mut out = String::new();
    let mut in_text = text_tags.is_empty(); // odt: all text nodes count
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let n = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if text_tags.contains(&n.as_str()) { in_text = true; }
                if space_tags.contains(&n.as_str()) { out.push(' '); }
            }
            Ok(Event::Empty(e)) => {
                let n = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if newline_tags.contains(&n.as_str()) { out.push('\n'); }
                if space_tags.contains(&n.as_str()) { out.push(' '); }
            }
            Ok(Event::End(e)) => {
                let n = String::from_utf8_lossy(e.name().as_ref()).to_string();
                if text_tags.contains(&n.as_str()) { in_text = false; }
                if newline_tags.contains(&n.as_str()) { out.push('\n'); }
            }
            Ok(Event::Text(t)) if in_text => {
                out.push_str(&t.unescape().map(|c| c.to_string()).unwrap_or_default());
            }
            Ok(Event::Eof) => break,
            Err(e) => bail!("document XML error: {e}"),
            _ => {}
        }
    }
    Ok(out)
}

/// Rough RTF to text: drop control words and groups like font tables.
fn rtf_text(rtf: &str) -> String {
    let mut out = String::new();
    let mut depth_skip: Option<usize> = None;
    let mut depth = 0usize;
    let mut uc = 1usize; // fallback chars after \uN
    let mut pending_skip = 0usize;
    let chars: Vec<char> = rtf.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '{' => { depth += 1; i += 1; }
            '}' => {
                if depth_skip == Some(depth) { depth_skip = None; }
                depth = depth.saturating_sub(1);
                i += 1;
            }
            '\\' => {
                i += 1;
                if i >= chars.len() { break; }
                let n = chars[i];
                if n == '\'' && i + 2 < chars.len() {
                    let hex: String = chars[i + 1..i + 3].iter().collect();
                    if pending_skip > 0 {
                        pending_skip -= 1;
                    } else if depth_skip.is_none() {
                        if let Ok(b) = u8::from_str_radix(&hex, 16) { out.push(cp1252(b)); }
                    }
                    i += 3;
                    continue;
                }
                if !n.is_ascii_alphabetic() {
                    if depth_skip.is_none() && (n == '\\' || n == '{' || n == '}') { out.push(n); }
                    if n == '*' { depth_skip.get_or_insert(depth); }
                    // A backslash at the end of a line is a paragraph mark too (Apple's programs write that).
                    if depth_skip.is_none() && (n == '\n' || n == '\r') { out.push('\n'); }
                    i += 1;
                    continue;
                }
                let start = i;
                while i < chars.len() && chars[i].is_ascii_alphabetic() { i += 1; }
                let word: String = chars[start..i].iter().collect();
                let nstart = i;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '-') { i += 1; }
                let num: Option<i32> = chars[nstart..i].iter().collect::<String>().parse().ok();
                if i < chars.len() && chars[i] == ' ' { i += 1; }
                let live = depth_skip.is_none();
                let sym = match word.as_str() {
                    "emdash" => Some('—'), "endash" => Some('–'), "lquote" => Some('‘'), "rquote" => Some('’'),
                    "ldblquote" => Some('“'), "rdblquote" => Some('”'), "bullet" => Some('•'), "emspace" | "enspace" | "qmspace" => Some(' '),
                    _ => None,
                };
                if let Some(c) = sym { if live { out.push(c); } continue; }
                if word == "uc" { uc = num.unwrap_or(1).max(0) as usize; continue; }
                if word == "u" {
                    if let Some(n) = num {
                        let code = if n < 0 { (n + 65536) as u32 } else { n as u32 };
                        if live { if let Some(c) = char::from_u32(code) { out.push(c); } }
                        pending_skip = uc; // the plain-text fallback that follows
                    }
                    continue;
                }
                match word.as_str() {
                    "fonttbl" | "colortbl" | "stylesheet" | "info" | "pict" | "header" | "footer" => {
                        depth_skip.get_or_insert(depth);
                    }
                    "par" | "line" if depth_skip.is_none() => out.push('\n'),
                    "tab" if depth_skip.is_none() => out.push('\t'),
                    _ => {}
                }
            }
            '\r' | '\n' => i += 1,
            _ => {
                if pending_skip > 0 {
                    pending_skip -= 1;
                } else if depth_skip.is_none() {
                    out.push(c);
                }
                i += 1;
            }
        }
    }
    out
}

/// Some PDFs space out every digit ("4 0 0 ml", "1 3 .5 fl oz", "3 0 seconds").
/// Join runs of single digits back together, and "3 .5" to "3.5".
pub fn join_spaced_digits(text: &str) -> String {
    text.lines()
        .map(|line| {
            let words: Vec<&str> = line.split(' ').collect();
            let digit = |w: &str| w.len() == 1 && w.as_bytes()[0].is_ascii_digit();
            let mut out: Vec<String> = Vec::new();
            let mut i = 0;
            while i < words.len() {
                let w = words[i];
                if digit(w) && i + 1 < words.len() && (digit(words[i + 1]) || words[i + 1].starts_with('.') && words[i + 1].len() > 1 && words[i + 1].as_bytes()[1].is_ascii_digit()) {
                    let mut joined = w.to_string();
                    let mut j = i + 1;
                    while j < words.len() && digit(words[j]) {
                        joined.push_str(words[j]);
                        j += 1;
                    }
                    if j < words.len() && words[j].starts_with('.') && words[j].len() > 1 && words[j].as_bytes()[1].is_ascii_digit() {
                        joined.push_str(words[j]);
                        j += 1;
                    }
                    out.push(joined);
                    i = j;
                } else {
                    out.push(w.to_string());
                    i += 1;
                }
            }
            out.join(" ")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_pages() {
        let h = "<html><head><title>x</title><style>p{}</style></head><body><h1>Policy &amp; terms</h1><p>Line\none<br>two</p><script>a<b</script></body></html>";
        assert_eq!(crate::extract::tidy(&html_text(h)), "Policy & terms\n\nLine one\ntwo");
        assert_eq!(rtf_text("{\\rtf1{\\fonttbl{\\f0 Arial;}}Dear Sir\\par Bye}").trim(), "Dear Sir\nBye");
        assert_eq!(rtf_text("{\\rtf1 One\\\nTwo}").trim(), "One\nTwo");
    }

    #[test]
    fn which_way_up() {
        let good = "Warranty for the kitchen dishwasher. Keep this page with your receipt.";
        let bad = "ɟo ʎʇuɐɹɹɐM JaMselSIp uacpjX aLD dəəX 7ZIƐ IdiaDaJ JnOX qjIm";
        assert!(reads_well(good) > 3.0 * reads_well(bad), "{} {}", reads_well(good), reads_well(bad));
    }

    fn up(j: &[u8]) -> image::metadata::Orientation {
        use image::ImageDecoder;
        image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(j)).unwrap().orientation().unwrap()
    }

    #[test]
    fn turning_jpegs() {
        use image::metadata::Orientation::*;
        let mut j = vec![];
        image::codecs::jpeg::JpegEncoder::new(&mut j).encode_image(&image::RgbImage::new(20, 10)).unwrap();
        let once = turn_jpeg(&j, 90).unwrap();
        assert_eq!(up(&once), Rotate90);
        let twice = turn_jpeg(&once, 90).unwrap();
        assert_eq!(up(&twice), Rotate180);
        assert_eq!(once.len(), twice.len(), "the note is changed, not added again");
        assert_eq!(up(&turn_jpeg(&twice, 180).unwrap()), NoTransforms);
    }

    #[test]
    fn turning_pdfs() {
        let dir = std::env::temp_dir().join(format!("docbox-turn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (j, a, b) = (dir.join("p.jpg"), dir.join("a.pdf"), dir.join("b.pdf"));
        image::RgbImage::new(20, 10).save(&j).unwrap();
        crate::scanner::write_pdf(&a, &[(j.clone(), 270, None), (j, 0, None)]).unwrap();
        turn(&a, &b, 180).unwrap();
        let d = lopdf::Document::load(&b).unwrap();
        let r: Vec<i64> = d.get_pages().into_values().map(|p| d.get_dictionary(p).unwrap().get(b"Rotate").unwrap().as_i64().unwrap()).collect();
        assert_eq!(r, [90, 180]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
