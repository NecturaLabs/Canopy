//! Decodes local raster diff sides on the repository worker, then displays them as textures.

use std::io::Cursor;
use std::path::Path;

use canopy_core::image_diff::{ImageSide, ImageSides};
use egui::{ColorImage, RichText, TextureHandle, Ui, vec2};
use image::{DynamicImage, ImageDecoder, ImageError, ImageFormat, ImageReader};

use crate::ui::theme::{self, palette};

/// Strict decoded dimensions and allocation bounds for each side: a square of the longest side at
/// four bytes a pixel.
const DECODE_SIDE: u32 = 8192;
const DECODE_BYTES: u64 = 256 * 1024 * 1024;
/// A small upload regardless of the size of the original or the window.
const TEXTURE_SIDE: u32 = 2048;

pub(crate) fn candidate(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ["png", "jpg", "jpeg"]
                .iter()
                .any(|x| ext.eq_ignore_ascii_case(x))
        })
}

#[derive(Debug)]
struct Picture {
    pixels: ColorImage,
    width: u32,
    height: u32,
    bytes: u32,
    format: &'static str,
}

#[derive(Debug)]
enum Side {
    Absent,
    Text,
    Picture(Picture),
    Omitted(&'static str),
}

#[derive(Debug)]
pub(crate) struct Preview {
    old: Side,
    new: Side,
}

fn decode_error(error: &ImageError) -> &'static str {
    match error {
        ImageError::Limits(_) => "This image is larger than the preview limit.",
        _ => "This image could not be decoded.",
    }
}

fn decode(bytes: &[u8]) -> Result<Picture, &'static str> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| decode_error(&ImageError::IoError(e)))?;
    let format = match reader.format() {
        Some(ImageFormat::Png) => "PNG",
        Some(ImageFormat::Jpeg) => "JPEG",
        _ => return Err("This image format cannot be previewed."),
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(DECODE_SIDE);
    limits.max_image_height = Some(DECODE_SIDE);
    limits.max_alloc = Some(DECODE_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| decode_error(&e))?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err("This image is larger than the preview limit.");
    }
    // The reader holds only its own buffers to the limit, not the picture it is read into.
    if decoder.total_bytes() > DECODE_BYTES {
        return Err("This image is larger than the preview limit.");
    }
    // A camera saves a turned photo as it was read and says how to show it.
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(decoder).map_err(|e| decode_error(&e))?;
    decoded.apply_orientation(orientation);
    let (width, height) = (decoded.width(), decoded.height());
    let scaled = if width.max(height) > TEXTURE_SIDE {
        decoded.thumbnail(TEXTURE_SIDE, TEXTURE_SIDE)
    } else {
        decoded
    };
    let rgba = scaled.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Ok(Picture {
        pixels: ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
        width,
        height,
        bytes: u32::try_from(bytes.len()).unwrap_or(u32::MAX),
        format,
    })
}

fn side(source: ImageSide) -> Side {
    match source {
        ImageSide::Absent => Side::Absent,
        ImageSide::Unreadable | ImageSide::Pointer => {
            Side::Omitted("This side is not a readable regular file.")
        }
        ImageSide::TooLarge => Side::Omitted("This image is larger than the preview limit."),
        ImageSide::Bytes(bytes) => match decode(&bytes) {
            Ok(picture) => Side::Picture(picture),
            Err(_)
                if !bytes.contains(&0)
                    && image::guess_format(&bytes).is_err()
                    && str::from_utf8(&bytes).is_ok() =>
            {
                Side::Text
            }
            Err(reason) => Side::Omitted(reason),
        },
    }
}

/// Identifies the two files, to tell an unchanged pair without keeping their bytes.
pub(crate) fn fingerprint(sides: &ImageSides) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    sides.hash(&mut hasher);
    hasher.finish()
}

impl Preview {
    pub(crate) fn from_sides(sides: ImageSides) -> Self {
        Self {
            old: side(sides.old),
            new: side(sides.new),
        }
    }

    pub(crate) fn use_regular_diff(&self) -> bool {
        matches!(self.old, Side::Absent | Side::Text)
            && matches!(self.new, Side::Absent | Side::Text)
    }

    pub(crate) fn has_picture(&self) -> bool {
        matches!(self.old, Side::Picture(_)) || matches!(self.new, Side::Picture(_))
    }

    pub(crate) fn omission(&self) -> &'static str {
        match (&self.old, &self.new) {
            (Side::Omitted(a), Side::Omitted(b)) if a != b => "Neither side could be previewed.",
            (Side::Omitted(reason), _) | (_, Side::Omitted(reason)) => reason,
            _ => "Git does not show line changes for binary files.",
        }
    }
}

#[derive(Default)]
pub(crate) struct Textures([Option<TextureHandle>; 2]);

impl std::fmt::Debug for Textures {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Textures").finish_non_exhaustive()
    }
}

pub(crate) fn show(ui: &mut Ui, preview: &Preview, textures: &mut Textures) {
    let viewport = ui
        .available_height()
        .min(ui.clip_rect().bottom() - ui.cursor().top());
    // Keep room for padding and a caption that wraps in a narrow History pane.
    let caption_room = theme::MD + theme::MD + theme::metrics().lead_size * 2.0 + theme::SM;
    let max_height = (viewport - caption_room).max(theme::SM);
    let out = egui::ScrollArea::vertical().show(ui, |ui| {
        egui::Frame::new()
            .inner_margin(egui::Margin::same(crate::ui::points_i8(theme::MD)))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let [old, new] = &mut textures.0;
                match (&preview.old, &preview.new) {
                    (Side::Absent, _) => show_side(ui, "New", &preview.new, new, max_height),
                    (_, Side::Absent) => show_side(ui, "Old", &preview.old, old, max_height),
                    _ => ui.columns(2, |columns| {
                        if let [a, b] = columns {
                            show_side(a, "Old", &preview.old, old, max_height);
                            show_side(b, "New", &preview.new, new, max_height);
                        }
                    }),
                }
            });
    });
    crate::ui::kit::surface::scroll_stop(ui, &out, "Picture");
}

fn show_side(
    ui: &mut Ui,
    title: &str,
    side: &Side,
    texture: &mut Option<TextureHandle>,
    max_height: f32,
) {
    let p = palette(ui.ctx());
    match side {
        Side::Absent => {}
        Side::Text => {
            ui.label(RichText::new(title).strong());
            ui.label(RichText::new("This side is not an image.").color(p.text_dim));
        }
        Side::Omitted(reason) => {
            ui.label(RichText::new(title).strong());
            ui.label(RichText::new(*reason).color(p.text_dim));
        }
        Side::Picture(picture) => {
            let label = format!(
                "{title} · {} · {} × {} · {}",
                picture.format,
                picture.width,
                picture.height,
                size_label(picture.bytes)
            );
            // The columns' justified layout would stretch its words.
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.label(RichText::new(caption(&label)).strong());
            });
            ui.add_space(theme::SM);
            let handle = texture.get_or_insert_with(|| {
                ui.ctx().load_texture(
                    format!("image-diff-{title}"),
                    picture.pixels.clone(),
                    egui::TextureOptions::LINEAR,
                )
            });
            // Decoded dimensions are already limited to DECODE_SIDE.
            let px = |n| f32::from(u16::try_from(n).unwrap_or_default());
            let natural = vec2(px(picture.width), px(picture.height));
            let scale = (ui.available_width() / natural.x)
                .min(max_height / natural.y)
                .min(1.0);
            let size = natural * scale;
            let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
            let rounding = egui::CornerRadius::ZERO;
            let tile = theme::SM;
            let visible = rect.intersect(ui.clip_rect());
            let painter = ui.painter().with_clip_rect(visible);
            // Only paint tiles inside the visible portion of the image to keep very tall
            // images cheap to pan.
            painter.rect_filled(rect, rounding, p.s().panel);
            let cell = |x: f32| (x / tile).ceil().max(0.0);
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the raster canvas fits an 8192x8192 bounded rectangle"
            )]
            let rows = cell(visible.bottom() - rect.top()) as u16;
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the raster canvas fits an 8192x8192 bounded rectangle"
            )]
            let cols = cell(rect.width()) as u16;
            for row in 0..rows {
                let y = rect.top() + f32::from(row) * tile;
                if y + tile >= visible.top() {
                    for col in (row % 2..cols).step_by(2) {
                        let x = rect.left() + f32::from(col) * tile;
                        let cell = egui::Rect::from_min_size(egui::pos2(x, y), vec2(tile, tile));
                        painter.rect_filled(cell, rounding, p.s().field);
                    }
                }
            }
            ui.place(
                rect,
                egui::Image::from_texture(&*handle)
                    .fit_to_exact_size(size)
                    .alt_text(label),
            );
            // Where a white or transparent picture ends on a pane of the same colour.
            painter.rect_stroke(
                rect,
                rounding,
                egui::Stroke::new(1.0, p.s().border),
                egui::StrokeKind::Inside,
            );
        }
    }
}

/// `facts` ("PNG · 2.4 KiB") as a caption that wraps between the facts, never inside one.
fn caption(facts: &str) -> String {
    facts
        .replace(' ', "\u{A0}")
        .replace("\u{A0}·\u{A0}", "\u{A0}· ")
}

fn size_label(bytes: u32) -> String {
    const KIB: u32 = 1024;
    const MIB: u32 = KIB * KIB;
    match bytes {
        0..KIB => format!("{bytes} B"),
        KIB..MIB => format!("{:.1} KiB", f64::from(bytes) / f64::from(KIB)),
        _ => format!("{:.1} MiB", f64::from(bytes) / f64::from(MIB)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_caption_breaks_between_its_facts_only() {
        let caption = caption("New · PNG · 200 × 120 · 2.4 KiB");
        let parts: Vec<&str> = caption.split(' ').collect();
        let facts = [
            "New\u{A0}·",
            "PNG\u{A0}·",
            "200\u{A0}×\u{A0}120\u{A0}·",
            "2.4\u{A0}KiB",
        ];
        assert_eq!(parts, facts);
    }

    #[test]
    fn png_and_jpeg_use_their_signature_and_keep_original_dimensions() {
        let png = decode(include_bytes!("../../../assets/icon-64.png")).unwrap();
        assert_eq!((png.format, png.width, png.height), ("PNG", 64, 64));
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut bytes)
            .encode(&[23; 18], 3, 2, image::ExtendedColorType::Rgb8)
            .unwrap();
        let jpeg = decode(&bytes).unwrap();
        assert_eq!((jpeg.format, jpeg.width, jpeg.height), ("JPEG", 3, 2));
    }

    /// A photo saved on its side with an EXIF note to turn it is shown, and measured, upright.
    #[test]
    fn a_jpeg_is_shown_the_way_up_its_exif_says() {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(&[23; 18], 3, 2, image::ExtendedColorType::Rgb8)
            .unwrap();
        // An APP1 segment with one little-endian TIFF entry: orientation (0x0112) = 6.
        let exif: &[u8] = b"\xFF\xE1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        jpeg.splice(2..2, exif.iter().copied());
        let picture = decode(&jpeg).unwrap();
        assert_eq!((picture.width, picture.height), (2, 3));
        assert_eq!(picture.pixels.size, [2, 3]);
    }

    /// The checksum at the end of a PNG chunk, over its name and data.
    fn png_crc(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(u32::MAX, |crc, &byte| {
            (0..8).fold(crc ^ u32::from(byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
            })
        })
    }

    #[test]
    fn rejects_unsupported_corrupt_and_oversized_images_and_resizes_large_ones() {
        fn png_of_size(width: u32, height: u32) -> Vec<u8> {
            let mut out = Cursor::new(Vec::new());
            DynamicImage::new_rgba8(width, height)
                .write_to(&mut out, ImageFormat::Png)
                .unwrap();
            out.into_inner()
        }
        assert_eq!(
            decode(b"GIF89a").unwrap_err(),
            "This image format cannot be previewed."
        );
        assert_eq!(
            decode(b"\x89PNG\r\n\x1a\n").unwrap_err(),
            "This image could not be decoded."
        );
        assert_eq!(
            decode(&png_of_size(DECODE_SIDE + 1, 1)).unwrap_err(),
            "This image is larger than the preview limit."
        );
        // 8192 by 8192 is accepted at 8 bits a channel, 256 MiB. At 16 it would take twice that:
        // the size in the header is enough to refuse it, before any of it is read.
        let mut deep = Cursor::new(Vec::new());
        DynamicImage::new_rgba16(1, 1)
            .write_to(&mut deep, ImageFormat::Png)
            .unwrap();
        let mut deep = deep.into_inner();
        let (header, sum) = (12..29, 29..33);
        deep[16..20].copy_from_slice(&DECODE_SIDE.to_be_bytes());
        deep[20..24].copy_from_slice(&DECODE_SIDE.to_be_bytes());
        let crc = png_crc(&deep[header]);
        deep[sum].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(
            decode(&deep).unwrap_err(),
            "This image is larger than the preview limit."
        );
        let image = decode(&png_of_size(TEXTURE_SIDE * 2, TEXTURE_SIDE)).unwrap();
        assert_eq!(
            (image.width, image.height),
            (TEXTURE_SIDE * 2, TEXTURE_SIDE)
        );
        assert_eq!(
            image.pixels.size,
            [TEXTURE_SIDE as usize, TEXTURE_SIDE as usize / 2]
        );
    }
}
