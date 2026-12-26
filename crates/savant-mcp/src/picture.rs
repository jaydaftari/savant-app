//! Pictures for AI apps to look at: a photo, screenshot or scan is handed over as an image, turned
//! the right way up and shrunk to the size models read, so the app sees what the user sees.

use std::io::{Cursor, Read};
use std::path::Path;

use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};

/// Models look at pictures no bigger than this on their longest side.
const MAX_SIDE: u32 = 1568;
/// The most a picture handed over may weigh (before it's encoded for sending).
const MAX_BYTES: usize = 1_000_000;
/// Pictures bigger than this on disk aren't opened.
const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct Picture {
    pub data: Vec<u8>,
    pub mime: &'static str,
}

/// The picture at `path`, ready to send; `Ok(None)` when it isn't a picture, `Err` with a reason
/// when it is one that can't be shown.
pub(crate) fn picture(path: &Path) -> Result<Option<Picture>, String> {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    let format = match ext.as_str() {
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "png" => ImageFormat::Png,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::WebP,
        "bmp" => ImageFormat::Bmp,
        "tif" | "tiff" => ImageFormat::Tiff,
        // iPhone photos and camera RAW files: macOS draws them.
        "heic" | "heif" | "avif" | "dng" | "cr2" | "cr3" | "nef" | "arw" | "raf" | "orf" | "rw2" => {
            if !savant_apple::AVAILABLE {
                return Err("HEIC, AVIF and camera RAW photos can only be shown on a Mac".into());
            }
            let data = savant_apple::jpeg(path, MAX_SIDE)?;
            return Ok(Some(Picture { data, mime: "image/jpeg" }));
        }
        _ => return Ok(None),
    };
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > MAX_FILE_BYTES {
        return Err("the picture is too large to show".into());
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_FILE_BYTES).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    prepare(bytes, format).map(Some)
}

fn prepare(bytes: Vec<u8>, format: ImageFormat) -> Result<Picture, String> {
    let damaged = |e: image::ImageError| format!("the picture couldn't be read: {e}");
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(damaged)?;
    let orientation = decoder.orientation().map_err(damaged)?;
    let (width, height) = decoder.dimensions();

    // Already fine as it is: a kind models read, upright, small enough.
    let sendable = match format {
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Gif => Some("image/gif"),
        ImageFormat::WebP => Some("image/webp"),
        _ => None,
    };
    if let Some(mime) = sendable
        && orientation == image::metadata::Orientation::NoTransforms
        && width.max(height) <= MAX_SIDE
        && bytes.len() <= MAX_BYTES
    {
        drop(decoder);
        return Ok(Picture { data: bytes, mime });
    }

    let mut picture = DynamicImage::from_decoder(decoder).map_err(damaged)?;
    picture.apply_orientation(orientation);
    if picture.width().max(picture.height()) > MAX_SIDE {
        picture = picture.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle);
    }
    // Screenshots and drawings stay sharp as PNG when that's small enough; photos go as JPEG.
    if picture.color().has_alpha() || format == ImageFormat::Png {
        let mut png = Vec::new();
        picture.write_to(&mut Cursor::new(&mut png), ImageFormat::Png).map_err(damaged)?;
        if png.len() <= MAX_BYTES {
            return Ok(Picture { data: png, mime: "image/png" });
        }
    }
    let rgb = DynamicImage::ImageRgb8(picture.to_rgb8());
    for quality in [85, 70, 50] {
        let mut jpeg = Vec::new();
        rgb.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, quality))
            .map_err(damaged)?;
        if jpeg.len() <= MAX_BYTES || quality == 50 {
            return Ok(Picture { data: jpeg, mime: "image/jpeg" });
        }
    }
    Err("the picture couldn't be made small enough to show".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let picture =
            image::RgbImage::from_fn(width, height, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 90]));
        let mut out = Vec::new();
        DynamicImage::ImageRgb8(picture).write_to(&mut Cursor::new(&mut out), ImageFormat::Png).expect("png");
        out
    }

    #[test]
    fn small_pictures_go_as_they_are() {
        let small = png(40, 30);
        let picture = prepare(small.clone(), ImageFormat::Png).expect("picture");
        assert_eq!((picture.mime, picture.data), ("image/png", small));
    }

    #[test]
    fn big_pictures_are_shrunk_to_what_models_read() {
        let picture = prepare(png(4000, 1000), ImageFormat::Png).expect("picture");
        assert!(picture.data.len() <= MAX_BYTES);
        let shrunk = image::load_from_memory(&picture.data).expect("readable");
        assert_eq!((shrunk.width(), shrunk.height()), (MAX_SIDE, 392));
    }

    #[test]
    fn photos_that_cant_be_shown_say_why() {
        assert!(picture(Path::new("missing/IMG_0001.HEIC")).is_err());
        assert!(picture(Path::new("notes.txt")).expect("not a picture").is_none());
        assert!(prepare(b"not a png".to_vec(), ImageFormat::Png).is_err());
    }
}
