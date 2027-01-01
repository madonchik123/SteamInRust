//! Still pictures decoded at the size they're drawn at, on a few threads.
//!
//! egui's own image loader decodes every picture in full (a 600×900 library
//! capsule is 2.2 MB as a texture, drawn at ~190×280) and starts a thread
//! per picture, so opening a page full of art decoded dozens at once. The
//! widgets ask for `<url>#sir-fit=<cover|contain>,<w>x<h>` (see
//! `ui::widgets::sized_url`); this loader reads the picture's bytes through
//! the normal (disk-cached) bytes loader, decodes and shrinks it on a small
//! pool, and keeps the result only until it's on the GPU.

use egui::ColorImage;
use egui::load::{BytesPoll, ImageLoadResult, ImageLoader, ImagePoll, LoadError, SizeHint};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Decoded pictures nobody picked up for this long are dropped.
const UNCLAIMED_FOR: Duration = Duration::from_secs(10);
/// Queued decode jobs skipped during scrolling are dropped instead of decoded.
const STALE_PENDING: Duration = Duration::from_millis(500);
const STALE_PASSES: u64 = 4;
const MAX_IMAGE_DIM: u32 = 8192;
const MAX_IMAGE_ALLOC: u64 = 64 << 20;

fn image_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC);
    limits
}

/// Cap inline rich-text/store image URLs through [`ui::widgets::sized_url`] (up to `1600×1200`)
/// so `SizedLoader` decodes and downscales them under [`image_limits`].
pub fn inline_url(url: &str, max_w: f32, max_h: f32, ppp: f32) -> String {
    let scale = if ppp.is_finite() && ppp > 0.0 { ppp } else { 1.0 };
    let w = if max_w.is_finite() { (max_w * scale).clamp(64.0, 1600.0) } else { 1600.0 };
    let h = if max_h.is_finite() { (max_h * scale).clamp(64.0, 1200.0) } else { 1200.0 };
    ui::widgets::sized_url(url, egui::vec2(w, h), false)
}

enum Entry {
    /// Pass number and time when this pending decode was last asked for.
    Pending(u64, Instant),
    Ready(Arc<ColorImage>, Instant),
    Failed(String),
}

struct Job {
    uri: String,
    bytes: egui::load::Bytes,
    cover: bool,
    w: u32,
    h: u32,
    ctx: egui::Context,
}

#[derive(Default)]
struct Queue {
    jobs: Vec<Job>,
    closed: bool,
}

pub struct SizedLoader {
    entries: Arc<Mutex<HashMap<String, Entry>>>,
    queue: Arc<(Mutex<Queue>, Condvar)>,
    pass: Arc<AtomicU64>,
    swept: Mutex<Instant>,
}

impl Drop for SizedLoader {
    fn drop(&mut self) {
        let (lock, cv) = &*self.queue;
        lock.lock().unwrap().closed = true;
        cv.notify_all();
    }
}

impl SizedLoader {
    pub fn install(ctx: &egui::Context) {
        Self::install_with_pass(ctx, Arc::new(AtomicU64::new(0)));
    }

    pub fn install_with_pass(ctx: &egui::Context, pass: Arc<AtomicU64>) {
        let entries: Arc<Mutex<HashMap<String, Entry>>> = Default::default();
        let queue: Arc<(Mutex<Queue>, Condvar)> = Default::default();
        // A few decoders: enough to keep up with scrolling, few enough that a
        // page of art doesn't hold dozens of full-size pictures at once.
        let threads = std::thread::available_parallelism().map(|n| (n.get() / 2).clamp(1, 3)).unwrap_or(2);
        for i in 0..threads {
            let (queue, entries, pass) = (queue.clone(), entries.clone(), pass.clone());
            let _ = std::thread::Builder::new().name(format!("picture-decode-{i}")).spawn(move || worker(&queue, &entries, &pass));
        }
        ctx.add_image_loader(Arc::new(SizedLoader { entries, queue, pass, swept: Mutex::new(Instant::now()) }));
    }

    /// Drop decoded pictures that were never uploaded (scrolled past while decoding).
    fn sweep(&self) {
        let mut swept = self.swept.lock().unwrap();
        if swept.elapsed() < Duration::from_secs(5) {
            return;
        }
        *swept = Instant::now();
        self.entries.lock().unwrap().retain(|_, e| !matches!(e, Entry::Ready(_, at) if at.elapsed() > UNCLAIMED_FOR));
    }
}

fn worker(queue: &(Mutex<Queue>, Condvar), entries: &Mutex<HashMap<String, Entry>>, pass: &AtomicU64) {
    let (lock, cv) = queue;
    loop {
        let job = {
            let mut q = lock.lock().unwrap();
            loop {
                // LIFO: decode what's on screen now before what was scrolled past.
                if let Some(job) = q.jobs.pop() {
                    break job;
                }
                if q.closed {
                    return;
                }
                q = cv.wait(q).unwrap();
            }
        };
        let now_pass = pass.load(Ordering::Relaxed);
        let stale = {
            let mut map = entries.lock().unwrap();
            match map.get(&job.uri) {
                Some(Entry::Pending(p, asked)) if now_pass.saturating_sub(*p) >= STALE_PASSES && asked.elapsed() > STALE_PENDING => {
                    map.remove(&job.uri);
                    true
                }
                Some(Entry::Pending(..)) => false,
                _ => true,
            }
        };
        if stale {
            continue;
        }
        let result = decode(&job.bytes, job.cover, job.w, job.h);
        let mut map = entries.lock().unwrap();
        // Forgotten meanwhile (another page): don't keep it.
        if let Some(Entry::Pending(p, asked)) = map.get(&job.uri) {
            let repaint = !(pass.load(Ordering::Relaxed).saturating_sub(*p) >= STALE_PASSES && asked.elapsed() > STALE_PENDING);
            map.insert(job.uri.clone(), match result {
                Ok(image) => Entry::Ready(Arc::new(image), Instant::now()),
                // Not a picture we can read: final (the widget shows its fallback).
                Err(e) => Entry::Failed(format!("{}can't decode: {e}", ui::widgets::GONE)),
            });
            drop(map);
            if repaint {
                job.ctx.request_repaint();
            }
        }
    }
}

/// Decode, then shrink so the picture still covers (or fits in) `w`×`h`.
fn decode(bytes: &[u8], cover: bool, w: u32, h: u32) -> Result<ColorImage, String> {
    let img = if crate::avif::is_avif(bytes) {
        crate::avif::decode(bytes, MAX_IMAGE_DIM, MAX_IMAGE_ALLOC)?
    } else {
        let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|e| e.to_string())?;
        reader.limits(image_limits());
        reader.decode().map_err(|e| e.to_string())?
    };
    let (iw, ih) = (img.width().max(1), img.height().max(1));
    let (sx, sy) = (w as f32 / iw as f32, h as f32 / ih as f32);
    let scale = if cover { sx.max(sy) } else { sx.min(sy) };
    let img = if scale < 0.9 {
        let (nw, nh) = (((iw as f32 * scale).ceil() as u32).max(1), ((ih as f32 * scale).ceil() as u32).max(1));
        img.resize_exact(nw, nh, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}

impl ImageLoader for SizedLoader {
    fn id(&self) -> &str {
        egui::generate_loader_id!(SizedLoader)
    }

    fn load(&self, ctx: &egui::Context, uri: &str, _: SizeHint) -> ImageLoadResult {
        let Some((url, cover, w, h)) = ui::widgets::parse_sized(uri) else {
            return Err(LoadError::NotSupported);
        };
        self.sweep();
        let now_pass = self.pass.load(Ordering::Relaxed);
        let now = Instant::now();
        {
            let mut map = self.entries.lock().unwrap();
            match map.get_mut(uri) {
                Some(Entry::Pending(p, asked)) => {
                    *p = now_pass;
                    *asked = now;
                    return Ok(ImagePoll::Pending { size: None });
                }
                Some(Entry::Ready(image, _)) => return Ok(ImagePoll::Ready { image: image.clone() }),
                Some(Entry::Failed(e)) => return Err(LoadError::Loading(e.clone())),
                None => {}
            }
        }
        match ctx.try_load_bytes(url) {
            Ok(BytesPoll::Ready { bytes, .. }) => {
                self.entries.lock().unwrap().insert(uri.to_string(), Entry::Pending(now_pass, now));
                // The decoder has its own copy now; the disk cache has the file.
                for loader in ctx.loaders().bytes.lock().iter() {
                    loader.forget(url);
                }
                let job = Job { uri: uri.to_string(), bytes, cover, w, h, ctx: ctx.clone() };
                let (lock, cv) = &*self.queue;
                lock.lock().unwrap().jobs.push(job);
                cv.notify_one();
                Ok(ImagePoll::Pending { size: None })
            }
            Ok(BytesPoll::Pending { size }) => Ok(ImagePoll::Pending { size }),
            Err(e) => Err(e),
        }
    }

    fn forget(&self, uri: &str) {
        self.entries.lock().unwrap().remove(uri);
    }

    fn forget_all(&self) {
        self.entries.lock().unwrap().clear();
    }

    fn byte_size(&self) -> usize {
        self.entries.lock().unwrap().values().map(|e| if let Entry::Ready(i, _) = e { i.pixels.len() * 4 } else { 0 }).sum()
    }

    fn has_pending(&self) -> bool {
        self.entries.lock().unwrap().values().any(|e| matches!(e, Entry::Pending(..)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 128]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    #[test]
    fn shrinks_to_the_drawn_size() {
        let capsule = jpeg(600, 900);
        // Cover 192×384: the width needs 192, the height 384 → 256×384.
        assert_eq!(decode(&capsule, true, 192, 384).unwrap().size, [256, 384]);
        // Contain in 192×384: the width limits → 192×288.
        assert_eq!(decode(&capsule, false, 192, 384).unwrap().size, [192, 288]);
        // Drawn about as large as it is: kept whole.
        assert_eq!(decode(&capsule, true, 600, 900).unwrap().size, [600, 900]);
        assert_eq!(decode(&capsule, true, 2048, 2048).unwrap().size, [600, 900]);
    }

    #[test]
    fn sized_urls_round_trip() {
        let url = "https://shared.steamstatic.com/store_item_assets/steam/apps/10/library_600x900.jpg?t=1";
        let sized = ui::widgets::sized_url(url, egui::vec2(180.0, 270.0), true);
        assert_eq!(ui::widgets::parse_sized(&sized), Some((url, true, 192, 384)));
        // Animations and huge draws stay plain.
        assert_eq!(ui::widgets::sized_url("https://x/a.gif", egui::vec2(10.0, 10.0), true), "https://x/a.gif");
        assert_eq!(ui::widgets::sized_url(url, egui::vec2(4000.0, 100.0), true), url);
        // AVIF is only read at a size: a huge draw gets the largest one.
        let avif = ui::widgets::sized_url("https://x/a.avif?t=1", egui::vec2(4000.0, 100.0), true);
        assert_eq!(ui::widgets::parse_sized(&avif), Some(("https://x/a.avif?t=1", true, 2048, 128)));
    }

    fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::new(w, h);
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn decode_rejects_oversized_dimensions_and_alloc() {
        let ok = png(100, 100);
        assert_eq!(decode(&ok, false, 1600, 1200).unwrap().size, [100, 100]);

        let wide = png(8193, 1);
        assert!(decode(&wide, false, 1600, 1200).is_err(), "expected width > 8192 to be rejected");

        let tall = png(1, 8193);
        assert!(decode(&tall, false, 1600, 1200).is_err(), "expected height > 8192 to be rejected");

        let bomb = png(5000, 5000);
        assert!(decode(&bomb, false, 1600, 1200).is_err(), "expected > 64 MiB allocation to be rejected");
    }

    #[test]
    fn inline_url_wraps_and_caps_through_sized_url() {
        let url = "https://cdn.example/post/banner.png?v=1";
        let wrapped = inline_url(url, 900.0, 700.0, 1.0);
        assert_eq!(ui::widgets::parse_sized(&wrapped), Some((url, false, 1024, 768)));

        let hidpi = inline_url(url, 900.0, 1200.0, 3.0);
        assert_eq!(ui::widgets::parse_sized(&hidpi), Some((url, false, 2048, 1536)));

        let zero = inline_url("https://cdn.example/shot.jpg", 0.0, 700.0, 1.0);
        assert_eq!(ui::widgets::parse_sized(&zero), Some(("https://cdn.example/shot.jpg", false, 64, 768)));

        assert_eq!(inline_url("https://cdn.example/anim.gif", 900.0, 700.0, 1.0), "https://cdn.example/anim.gif");
        assert_eq!(inline_url("file:///tmp/x.png", 900.0, 700.0, 1.0), "file:///tmp/x.png");
    }
}
