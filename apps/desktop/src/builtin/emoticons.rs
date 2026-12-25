//! Steam Economy emoticons, shared by chat and Community markup. The normal
//! image loader supplies cached bytes, including negative results and retries.

use egui::load::{BytesPoll, SizedTexture, TexturePoll};
use egui::{Context, Image, Rect, Ui, Vec2};
use model::chat;
use ui::{Theme, widgets as w};

pub fn texture(ctx: &Context, name: &str, size: Vec2, large: bool) -> Option<SizedTexture> {
    texture_from_urls(ctx, chat::emoticon_urls(name, large), size, false).0
}

/// Returns `(texture, pending)`. `always_from_bytes` forces `Image::from_bytes`
/// for extensionless URLs (stickers can be static PNG/JPEG, APNG, GIF or WebP).
fn texture_from_urls(ctx: &Context, urls: impl IntoIterator<Item = String>, size: Vec2, always_from_bytes: bool) -> (Option<SizedTexture>, bool) {
    for url in urls {
        let bytes = match ctx.try_load_bytes(&url) {
            Ok(BytesPoll::Pending { .. }) => return (None, true),
            Ok(BytesPoll::Ready { bytes, .. }) => bytes,
            Err(_) => continue,
        };
        // Economy URLs have no extension. From bytes, egui detects GIF/WebP
        // by magic and routes them to its existing animation loaders.
        let animated = egui::has_gif_magic_header(&bytes) || egui::has_webp_header(&bytes);
        let animation = animated.then(|| egui::Id::unique(&url));
        let has_frames = || {
            animation.is_some_and(|id| {
                ctx.data(|data| data.get_temp::<egui::FrameDurations>(id).is_some())
            })
        };
        let had_frames = has_frames();
        let image = if animated || always_from_bytes {
            Image::from_bytes(url, bytes)
        } else {
            Image::new(url)
        };
        match image.load_for_size(ctx, size) {
            Ok(TexturePoll::Ready { texture }) => {
                if !had_frames && has_frames() {
                    ctx.request_repaint();
                }
                return (Some(texture), false);
            }
            Ok(TexturePoll::Pending { .. }) => return (None, true),
            Err(_) => continue,
        }
    }
    (None, false)
}

pub fn sticker_texture(ctx: &Context, name: &str, size: Vec2) -> (Option<SizedTexture>, bool) {
    texture_from_urls(ctx, chat::sticker_urls(name), size, true)
}

/// Draw a sticker in a fixed-size picker or reaction cell with a fallback.
pub fn sticker_cell(ui: &Ui, t: &Theme, rect: Rect, name: &str) {
    let (tex, pending) = sticker_texture(ui.ctx(), name, rect.size());
    if let Some(texture) = tex {
        paint(ui, rect, texture);
    } else if !pending {
        ui.painter()
            .with_clip_rect(rect.intersect(ui.clip_rect()))
            .text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                format!("[{name}]"),
                w::font(t.typography.body_s.size.min(rect.height())),
                t.text_dim,
            );
    }
}

/// Draw a standalone sticker in a chat message (spinner while loading, name fallback on failure).
pub fn sticker_block(ui: &mut Ui, t: &Theme, name: &str, size: f32) {
    let (tex, pending) = sticker_texture(ui.ctx(), name, Vec2::splat(size));
    if let Some(texture) = tex {
        let scale = (size / texture.size.x.max(1.0)).min(size / texture.size.y.max(1.0));
        let drawn = texture.size * scale;
        let (rect, response) = ui.allocate_exact_size(drawn, egui::Sense::hover());
        Image::new(texture).paint_at(ui, rect);
        response.on_hover_text(name);
    } else if pending {
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
        ui.put(rect, egui::Spinner::new().size(size * 0.28));
        response.on_hover_text(name);
    } else {
        ui.add(egui::Label::new(w::body_m(t, format!("[{name}]"), t.text_dim)).wrap_mode(egui::TextWrapMode::Extend))
            .on_hover_text(name);
    }
}

pub fn paint(ui: &Ui, rect: Rect, texture: SizedTexture) {
    let scale = (rect.width() / texture.size.x).min(rect.height() / texture.size.y);
    Image::new(texture).paint_at(
        ui,
        Rect::from_center_size(rect.center(), texture.size * scale),
    );
}

/// Draw in a fixed-size picker or reaction cell, retaining a visible fallback.
pub fn cell(ui: &Ui, t: &Theme, rect: Rect, name: &str) {
    if let Some(texture) = texture(ui.ctx(), name, rect.size(), false) {
        paint(ui, rect, texture);
    } else {
        ui.painter()
            .with_clip_rect(rect.intersect(ui.clip_rect()))
            .text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                format!(":{name}:"),
                w::font(t.typography.body_s.size.min(rect.height())),
                t.text_dim,
            );
    }
}

/// In text, use a real label when an asset isn't available, so its full code
/// remains readable and surrounding words and whitespace are untouched.
pub fn inline(ui: &mut Ui, t: &Theme, name: &str, size: f32, large: bool) {
    let label = format!(":{name}:");
    if let Some(texture) = texture(ui.ctx(), name, Vec2::splat(size), large) {
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
        paint(ui, rect, texture);
        response.on_hover_text(label);
    } else {
        ui.add(egui::Label::new(w::body_m(t, label, t.text)).wrap_mode(egui::TextWrapMode::Extend));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, Frame, Rgba, RgbaImage, codecs::gif::GifEncoder};

    #[test]
    fn falls_back_to_the_regular_asset_and_preserves_animation() {
        let ctx = Context::default();
        egui_extras::install_image_loaders(&ctx);
        let mut gif = Vec::new();
        let frames = [[255, 0, 0, 255], [0, 0, 255, 255]]
            .into_iter()
            .map(|color| {
                Frame::from_parts(
                    RgbaImage::from_pixel(2, 2, Rgba(color)),
                    0,
                    0,
                    Delay::from_numer_denom_ms(100, 1),
                )
            });
        GifEncoder::new(&mut gif).encode_frames(frames).unwrap();
        // No large asset is available. The regular URL has no file extension.
        let url = chat::emoticon_urls("thehorse", false).next().unwrap();
        ctx.include_bytes(url, gif);
        let mut frames = Vec::new();
        for time in [0.0, 0.12] {
            let input = egui::RawInput {
                time: Some(time),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |_| {
                let found = texture(&ctx, "thehorse", Vec2::splat(24.0), true).unwrap();
                assert_eq!(found.size, Vec2::splat(2.0));
                frames.push(found.id);
                assert!(texture(&ctx, "unknown", Vec2::splat(24.0), false).is_none());
                assert!(texture(&ctx, "../invalid", Vec2::splat(24.0), false).is_none());
            });
            out.textures_delta.clear();
        }
        assert_ne!(frames[0], frames[1]);
    }

    #[test]
    fn sticker_falls_back_to_fastly_and_decodes_extensionless_png() {
        let ctx = Context::default();
        egui_extras::install_image_loaders(&ctx);
        let mut png = Vec::new();
        let img = RgbaImage::from_pixel(4, 4, Rgba([10, 200, 120, 255]));
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let urls: Vec<_> = chat::sticker_urls("cool_sticker").collect();
        assert_eq!(urls.len(), 2);
        // Only register on the Fastly fallback URL (no file extension).
        ctx.include_bytes(urls[1].clone(), png);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let mut done = false;
            let mut out = ctx.run_ui(egui::RawInput::default(), |_| {
                let (found, pending) = sticker_texture(&ctx, "cool_sticker", Vec2::splat(120.0));
                if let Some(tex) = found {
                    assert!(!pending);
                    assert_eq!(tex.size, Vec2::splat(4.0));
                    assert!(sticker_texture(&ctx, "../bad", Vec2::splat(120.0)).0.is_none());
                    done = true;
                } else {
                    assert!(pending, "expected extensionless PNG sticker to decode or stay pending");
                }
            });
            out.textures_delta.clear();
            if done {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "sticker PNG didn't finish decoding");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    #[ignore = "downloads :thehorse: from Steam's public Economy CDN"]
    fn live_horse_renders_with_desktop_image_loaders() {
        let ctx = Context::default();
        let rt = tokio::runtime::Runtime::new().unwrap();
        egui_extras::install_image_loaders(&ctx);
        crate::image_cache::ImageCache::install(&ctx, rt.handle().clone());
        let (tx, rx) = std::sync::mpsc::channel();
        ctx.set_request_repaint_callback(move |_| {
            let _ = tx.send(());
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            let mut ready = [false; 2];
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                for (index, large) in [false, true].into_iter().enumerate() {
                    if let Some(texture) = texture(ui.ctx(), "thehorse", Vec2::splat(24.0), large) {
                        assert!(texture.size.x > 1.0 && texture.size.y > 1.0);
                        let (rect, _) =
                            ui.allocate_exact_size(Vec2::splat(24.0), egui::Sense::hover());
                        paint(ui, rect, texture);
                        ready[index] = true;
                    }
                }
            });
            out.textures_delta.clear();
            if ready == [true; 2] {
                break;
            }
            rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .expect("Steam emoticon didn't render before the deadline");
        }
    }
}
