//! The Windows version of helper.rs: the same jobs, done with what Windows
//! itself has. Text recognition is Windows.Media.Ocr, PDF pages are drawn by
//! Windows.Data.Pdf, odd picture formats go through Windows' own decoders, and
//! thumbnails of Word files and the like come from File Explorer.

use anyhow::{anyhow, bail, Context, Result};
use image::{DynamicImage, RgbImage};
use std::path::{Path, PathBuf};
use windows::core::{HSTRING, PCWSTR};
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat, BitmapTransform, ColorManagementMode, ExifOrientationMode, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS};
use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT, FO_DELETE,
    SHFILEOPSTRUCTW, SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_THUMBNAILONLY,
};

/// Run a job on a thread of its own: the window's thread is set up in a way
/// that Windows' newer parts can't be waited for on.
fn apart<T: Send>(f: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|s| s.spawn(f).join().unwrap_or_else(|_| Err(anyhow!("that file couldn't be handled"))))
}

/// The full path, with backslashes only.
fn full(p: &Path) -> PathBuf {
    let a = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    PathBuf::from(a.to_string_lossy().replace('/', "\\"))
}

// ---------------------------------------------------------------- pictures and pages

fn stream(bytes: &[u8]) -> windows::core::Result<InMemoryRandomAccessStream> {
    let s = InMemoryRandomAccessStream::new()?;
    let w = DataWriter::CreateDataWriter(&s)?;
    w.WriteBytes(bytes)?;
    w.StoreAsync()?.get()?;
    w.DetachStream()?;
    s.Seek(0)?;
    Ok(s)
}

/// Any picture Windows can read, the right way up, on white, at most `max` pixels.
fn decode(s: &InMemoryRandomAccessStream, max: u32) -> Result<RgbImage> {
    let d = BitmapDecoder::CreateAsync(s)?.get().context("Windows can't open that kind of picture")?;
    let (w, h) = (d.PixelWidth()?, d.PixelHeight()?);
    let sc = (max as f64 / w.max(h).max(1) as f64).min(1.0);
    let (sw, sh) = (((w as f64 * sc) as u32).max(1), ((h as f64 * sc) as u32).max(1));
    let t = BitmapTransform::new()?;
    t.SetScaledWidth(sw)?;
    t.SetScaledHeight(sh)?;
    t.SetInterpolationMode(windows::Graphics::Imaging::BitmapInterpolationMode::Fant)?;
    let px = d
        .GetPixelDataTransformedAsync(BitmapPixelFormat::Rgba8, BitmapAlphaMode::Straight, &t, ExifOrientationMode::RespectExifOrientation, ColorManagementMode::ColorManageToSRgb)?
        .get()?
        .DetachPixelData()?;
    let sideways = d.OrientedPixelWidth()? != w;
    let (ow, oh) = if sideways { (sh, sw) } else { (sw, sh) };
    on_white(ow, oh, &px, false)
}

fn on_white(w: u32, h: u32, rgba: &[u8], premultiplied: bool) -> Result<RgbImage> {
    let mut out = Vec::with_capacity((w * h * 3) as usize);
    for p in rgba.chunks_exact(4) {
        let a = p[3] as u32;
        for c in &p[..3] {
            let c = if premultiplied { *c as u32 } else { *c as u32 * a / 255 };
            out.push((c + 255 - a).min(255) as u8);
        }
    }
    RgbImage::from_raw(w, h, out).ok_or_else(|| anyhow!("the picture came out the wrong size"))
}

/// A picture file, the right way up, at most `max` pixels.
fn load(file: &Path, max: u32) -> Result<RgbImage> {
    let bytes = std::fs::read(file)?;
    let ours = (|| -> Result<DynamicImage> {
        use image::ImageDecoder;
        let mut d = image::ImageReader::new(std::io::Cursor::new(&bytes)).with_guessed_format()?.into_decoder()?;
        let o = d.orientation()?;
        let mut i = DynamicImage::from_decoder(d)?;
        i.apply_orientation(o);
        Ok(i)
    })();
    match ours {
        Ok(i) => {
            let i = if i.width().max(i.height()) > max { i.resize(max, max, image::imageops::FilterType::Triangle) } else { i };
            let rgba = i.to_rgba8();
            on_white(rgba.width(), rgba.height(), &rgba, false)
        }
        Err(_) => decode(&stream(&bytes)?, max),
    }
}

/// Draw a PDF's pages, one after another, until `each` says stop.
fn pdf_pages(file: &Path, max: u32, mut each: impl FnMut(RgbImage) -> bool) -> Result<()> {
    let doc = PdfDocument::LoadFromStreamAsync(&stream(&std::fs::read(file)?)?)?.get().context("couldn't open that PDF")?;
    for i in 0..doc.PageCount()? {
        let page = doc.GetPage(i)?;
        let size = page.Size()?;
        let sc = max as f32 / size.Width.max(size.Height).max(1.0);
        let o = PdfPageRenderOptions::new()?;
        o.SetDestinationWidth(((size.Width * sc) as u32).max(1))?;
        o.SetDestinationHeight(((size.Height * sc) as u32).max(1))?;
        let out = InMemoryRandomAccessStream::new()?;
        page.RenderWithOptionsToStreamAsync(&out, &o)?.get()?;
        out.Seek(0)?;
        if !each(decode(&out, max)?) {
            break;
        }
    }
    Ok(())
}

/// The first page of a PDF, or the picture itself.
fn first_page(file: &Path, max: u32) -> Result<RgbImage> {
    if crate::extract::is_pdf(file) {
        let mut got = None;
        pdf_pages(file, max, |p| {
            got = Some(p);
            false
        })?;
        return got.ok_or_else(|| anyhow!("that PDF has no pages"));
    }
    if crate::extract::is_image(file) {
        return load(file, max);
    }
    explorer(file, max, SIIGBF_THUMBNAILONLY)
}

/// The picture File Explorer shows for a file.
fn explorer(file: &Path, px: u32, how: SIIGBF) -> Result<RgbImage> {
    // SAFETY: plain calls into Windows; everything taken is given back below.
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let got = (|| -> Result<RgbImage> {
            let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(full(file).as_os_str()), None)?;
            let bmp = item.GetImage(SIZE { cx: px as i32, cy: px as i32 }, how | SIIGBF_BIGGERSIZEOK)?;
            let mut b = BITMAP::default();
            GetObjectW(bmp.into(), std::mem::size_of::<BITMAP>() as i32, Some(&mut b as *mut _ as *mut _));
            let (w, h) = (b.bmWidth.unsigned_abs(), b.bmHeight.unsigned_abs());
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w as i32, biHeight: -(h as i32), biPlanes: 1, biBitCount: 32, ..Default::default() },
                ..Default::default()
            };
            let mut px = vec![0u8; (w * h * 4) as usize];
            let dc = GetDC(None);
            let n = GetDIBits(dc, bmp, 0, h, Some(px.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
            ReleaseDC(None, dc);
            let _ = DeleteObject(bmp.into());
            if n == 0 || w == 0 || h == 0 {
                bail!("no picture");
            }
            // Pictures without transparency come with it set to zero throughout.
            let solid = px.chunks_exact(4).all(|p| p[3] == 0);
            for p in px.chunks_exact_mut(4) {
                p.swap(0, 2);
                if solid {
                    p[3] = 255;
                }
            }
            on_white(w, h, &px, true)
        })();
        if com {
            CoUninitialize();
        }
        got
    }
}

fn save_jpeg(img: &RgbImage, out: &Path, quality: u8) -> Result<()> {
    let mut b = vec![];
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut b, quality).encode_image(img)?;
    std::fs::write(out, b).with_context(|| format!("couldn't write {}", out.display()))
}

// ---------------------------------------------------------------- reading

fn engine() -> Result<OcrEngine> {
    if let Ok(e) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(e);
    }
    for l in OcrEngine::AvailableRecognizerLanguages()? {
        if let Ok(e) = OcrEngine::TryCreateFromLanguage(&l) {
            return Ok(e);
        }
    }
    bail!("Windows has no text recognition installed. Add it in Windows Settings > Time & language > Language & region > (your language) > Language options.")
}

fn read(e: &OcrEngine, img: &RgbImage) -> Result<String> {
    let most = OcrEngine::MaxImageDimension()?.max(1000);
    let small;
    let img = if img.width().max(img.height()) > most {
        small = DynamicImage::ImageRgb8(img.clone()).resize(most, most, image::imageops::FilterType::Triangle).to_rgb8();
        &small
    } else {
        img
    };
    let mut bgra = Vec::with_capacity((img.width() * img.height() * 4) as usize);
    for p in img.pixels() {
        bgra.extend_from_slice(&[p[2], p[1], p[0], 255]);
    }
    let w = DataWriter::new()?;
    w.WriteBytes(&bgra)?;
    let bmp = SoftwareBitmap::CreateCopyFromBuffer(&w.DetachBuffer()?, BitmapPixelFormat::Bgra8, img.width() as i32, img.height() as i32)?;
    let got = e.RecognizeAsync(&bmp)?.get()?;
    let mut out = String::new();
    for l in got.Lines()? {
        out.push_str(&l.Text()?.to_string_lossy());
        out.push('\n');
    }
    Ok(out)
}

pub fn pdf_text(file: &Path) -> Result<String> {
    // The PDF reader can give up abruptly on odd files; `apart` contains that.
    apart(|| Ok(crate::office::join_spaced_digits(&pdf_extract::extract_text(file)?)))
}

pub fn ocr(file: &Path) -> Result<String> {
    apart(|| {
        let e = engine()?;
        if !crate::extract::is_pdf(file) {
            return read(&e, &load(file, 3000)?);
        }
        let mut parts = vec![];
        let mut bad = None;
        pdf_pages(file, 2400, |p| {
            match read(&e, &p) {
                Ok(t) => parts.push(t),
                Err(x) => bad = Some(x),
            }
            true
        })?;
        match bad {
            Some(x) if parts.is_empty() => Err(x),
            _ => Ok(parts.join("\n\n")),
        }
    })
}

/// How far (0, 90, 180, 270 clockwise) to turn a scanned page so its text is upright.
/// Windows doesn't say which way text runs, so the page is read all four ways.
pub fn orient(file: &Path) -> u32 {
    apart(|| {
        let e = engine()?;
        let mut img = first_page(file, 1700)?;
        let mut best = (0, 0.0);
        let mut as_is = 0.0;
        for deg in [0, 90, 180, 270] {
            if deg > 0 {
                img = image::imageops::rotate90(&img);
            }
            let s = crate::office::reads_well(&read(&e, &img)?);
            if deg == 0 {
                as_is = s;
            }
            if s > best.1 {
                best = (deg, s);
            }
        }
        Ok(if best.1 >= 12.0 && best.1 > as_is * 1.5 { best.0 } else { 0 })
    })
    .unwrap_or(0)
}

/// Is text recognition there? (Nothing to prepare on Windows.)
pub fn warmup() -> Result<String> {
    apart(|| engine().map(|_| "ok".to_string()))
}

// ---------------------------------------------------------------- pictures for the window

pub fn thumb(file: &Path, out: &Path, px: u32) -> Result<()> {
    apart(|| {
        let img = first_page(file, px).or_else(|_| explorer(file, px, SIIGBF(0)))?;
        img.save_with_format(out, image::ImageFormat::Png)?;
        Ok(())
    })
}

pub fn jpeg(file: &Path, out: &Path, px: u32) -> Result<()> {
    apart(|| save_jpeg(&first_page(file, px)?, out, 85))
}

// ---------------------------------------------------------------- changing files

pub fn turn(file: &Path, out: &Path, deg: u32) -> Result<()> {
    apart(|| crate::office::turn(file, out, deg))
}

/// Pictures -> one PDF, a page each, in the order given.
pub fn combine(out: &Path, pics: &[PathBuf]) -> Result<()> {
    apart(|| {
        let dir = crate::config::cache_dir("tmp").join(format!("combine-{}", chrono::Local::now().timestamp_millis()));
        std::fs::create_dir_all(&dir)?;
        let done = (|| {
            let mut pages = vec![];
            for p in pics {
                let Ok(img) = load(p, 2400) else { continue };
                let f = dir.join(format!("{:03}.jpg", pages.len()));
                save_jpeg(&img, &f, 90)?;
                // About 200 pixels per inch, so a phone photo of a letter is a letter-sized page.
                pages.push((f, 0, Some(200)));
            }
            if pages.is_empty() {
                bail!("none of those could be read as pictures");
            }
            crate::scanner::write_pdf(out, &pages)
        })();
        let _ = std::fs::remove_dir_all(&dir);
        done
    })
}

// ---------------------------------------------------------------- the Recycle Bin

/// Only drives built into the PC have a Recycle Bin. On any other, Windows
/// would delete the file for good without saying so.
fn has_bin(file: &Path) -> bool {
    const FIXED: u32 = 3;
    let mut root = [0u16; 512];
    // SAFETY: both strings end in zero, and `root` is as long as we say.
    unsafe { GetVolumePathNameW(&HSTRING::from(full(file).as_os_str()), &mut root).is_ok() && GetDriveTypeW(PCWSTR(root.as_ptr())) == FIXED }
}

fn recycle(file: &Path) -> Result<()> {
    let mut from: Vec<u16> = full(file).to_string_lossy().encode_utf16().collect();
    from.extend([0, 0]); // the list of files ends with an empty one
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        ..Default::default()
    };
    // SAFETY: `from` outlives the call.
    let code = unsafe { SHFileOperationW(&mut op) };
    if code != 0 || op.fAnyOperationsAborted.as_bool() || file.exists() {
        bail!("couldn't move it to the Recycle Bin (is it open in another program?)");
    }
    Ok(())
}

pub fn trash(file: &Path) -> Result<()> {
    if !file.exists() {
        return Ok(());
    }
    apart(|| {
        if has_bin(file) {
            return recycle(file);
        }
        // Put a copy in this PC's Recycle Bin, then delete the file there.
        let dir = crate::config::cache_dir("tmp").join(format!("trash-{}", chrono::Local::now().timestamp_millis()));
        let done = (|| -> Result<()> {
            std::fs::create_dir_all(&dir)?;
            let copy = dir.join(file.file_name().unwrap_or_default());
            std::fs::copy(file, &copy).context("couldn't copy the file to this PC")?;
            if std::fs::metadata(&copy)?.len() != std::fs::metadata(file)?.len() {
                bail!("couldn't copy the whole file to this PC");
            }
            recycle(&copy)?;
            std::fs::remove_file(file).context("couldn't delete the file from the library")
        })();
        let _ = std::fs::remove_dir_all(&dir);
        done
    })
}
