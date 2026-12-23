//! Taking a filed scan or picture apart into its page pictures, so it can be
//! cropped, and putting it back together. Pages that aren't cropped keep their
//! exact picture data.

use anyhow::{bail, Context, Result};
use flatterscan::PageBox;
use std::path::{Path, PathBuf};

/// One page, waiting in a folder of its own while it's being cropped.
#[derive(Clone, Debug)]
pub struct Page {
    pub file: PathBuf,
    /// Pixels, as stored (before turning).
    pub size: (u32, u32),
    /// How far it's shown turned, clockwise.
    pub turn: u32,
    pub dpi: u32,
    pub area: Option<PageBox>,
}

fn is_jpeg(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"))
}

/// Can this kind of file be cropped? (For a PDF it depends on what's in it.)
pub fn croppable(p: &Path) -> bool {
    is_jpeg(p) || crate::extract::is_pdf(p)
}

/// The pages of a scanned PDF or a JPEG, copied into `dir`.
pub fn take_apart(file: &Path, dir: &Path) -> Result<Vec<Page>> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    let save = |n: usize, data: &[u8], turn: u32, dpi: Option<u32>| -> Result<Page> {
        let i = crate::scanner::jpeg_info(data)?;
        let f = dir.join(format!("{n:03}.jpg"));
        std::fs::write(&f, data)?;
        Ok(Page { file: f, size: (i.w, i.h), turn, dpi: dpi.unwrap_or(i.dpi), area: None })
    };
    if is_jpeg(file) {
        let data = std::fs::read(file)?;
        return Ok(vec![save(1, &data, exif_turn(&data)?, None)?]);
    }
    let not = "This PDF isn't a plain scan, so it can't be cropped.";
    let doc = lopdf::Document::load(file).context("couldn't read the PDF")?;
    if doc.is_encrypted() {
        bail!("This PDF is protected, so it can't be cropped.");
    }
    let mut out = vec![];
    for (n, id) in doc.get_pages() {
        let pics = doc.get_page_images(id).map_err(|_| anyhow::anyhow!(not))?;
        let text = doc.get_page_fonts(id).map(|f| !f.is_empty()).unwrap_or(true);
        let [pic] = pics.as_slice() else { bail!("{not}") };
        if text || pic.filters.as_deref() != Some(&["DCTDecode".to_string()]) {
            bail!("{not}");
        }
        // Turned and sized as the page says (either may be set for all pages at once).
        let look = |key: &[u8]| {
            let mut d = doc.get_dictionary(id).ok()?;
            loop {
                if let Ok(v) = d.get(key) {
                    return doc.dereference(v).ok().map(|x| x.1.clone());
                }
                d = doc.get_dictionary(d.get(b"Parent").ok()?.as_reference().ok()?).ok()?;
            }
        };
        let turn = look(b"Rotate").and_then(|r| r.as_i64().ok()).unwrap_or(0).rem_euclid(360) as u32;
        let wide = look(b"MediaBox").and_then(|b| {
            let v: Vec<f64> = b.as_array().ok()?.iter().filter_map(|x| x.as_float().ok().map(f64::from)).collect();
            (v.len() == 4).then(|| (v[2] - v[0]).abs())
        });
        let dpi = wide.filter(|w| *w > 10.0).map(|w| (pic.width as f64 * 72.0 / w).round() as u32);
        out.push(save(n as usize, pic.content, turn, dpi).context(not)?);
    }
    if out.is_empty() {
        bail!("{not}");
    }
    Ok(out)
}

/// Cut the pages that have a box, for good, and put them all together again as
/// the same kind of file.
pub fn put_together(pages: &[Page], like: &Path, out: &Path) -> Result<()> {
    for p in pages {
        if let Some(b) = &p.area {
            let cut = crate::crop::cut_jpeg(&std::fs::read(&p.file)?, b, p.dpi)?;
            std::fs::write(&p.file, cut)?;
        }
    }
    if crate::extract::is_pdf(like) {
        return crate::scanner::write_pdf(out, &pages.iter().map(|p| (p.file.clone(), p.turn, Some(p.dpi))).collect::<Vec<_>>());
    }
    // A cut picture is written without its old notes; note again which way is up.
    if pages[0].turn == 0 {
        std::fs::copy(&pages[0].file, out)?;
        return Ok(());
    }
    crate::helper::turn(&pages[0].file, out, pages[0].turn)
}

/// How far a camera says its picture should be turned.
fn exif_turn(jpeg: &[u8]) -> Result<u32> {
    use image::metadata::Orientation::*;
    use image::ImageDecoder;
    let mut d = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(jpeg))?;
    Ok(match d.orientation()? {
        NoTransforms => 0,
        Rotate90 => 90,
        Rotate180 => 180,
        Rotate270 => 270,
        _ => bail!("This picture is stored mirrored, so it can't be cropped."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apart_and_together() {
        let dir = std::env::temp_dir().join(format!("docbox-pages-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut files = vec![];
        for (n, c) in [(1u8, 40u8), (2, 210)] {
            let img = image::RgbImage::from_pixel(850, 1100, image::Rgb([c, 90, 90]));
            let mut j = vec![];
            let mut e = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut j, 90);
            e.set_pixel_density(image::codecs::jpeg::PixelDensity::dpi(100));
            e.encode_image(&img).unwrap();
            let f = dir.join(format!("in{n}.jpg"));
            std::fs::write(&f, &j).unwrap();
            files.push((f, if n == 1 { 90 } else { 0 }, None));
        }
        let pdf = dir.join("scan.pdf");
        crate::scanner::write_pdf(&pdf, &files).unwrap();
        let mut p = take_apart(&pdf, &dir.join("a")).unwrap();
        assert_eq!(p.iter().map(|p| (p.size, p.turn, p.dpi)).collect::<Vec<_>>(), [((850, 1100), 90, 100), ((850, 1100), 0, 100)]);
        p[0].area = Some(PageBox { x: 300.0, y: 300.0, w: 400.0, h: 200.0, angle: 0.0 });
        let new = dir.join("new.pdf");
        put_together(&p, &pdf, &new).unwrap();
        let q = take_apart(&new, &dir.join("b")).unwrap();
        assert_eq!(q.iter().map(|p| (p.size, p.turn, p.dpi)).collect::<Vec<_>>(), [((400, 200), 90, 100), ((850, 1100), 0, 100)]);
        // The page without a box is the very same picture.
        assert_eq!(std::fs::read(&q[1].file).unwrap(), std::fs::read(&files[1].0).unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
