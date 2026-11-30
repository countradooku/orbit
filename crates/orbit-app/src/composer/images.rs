//! Getting a picture ready to send, off the UI thread: HEIC photos (what
//! iPhones take) become JPEG, which every agent reads, and large photos are
//! scaled down to [`MAX_EDGE`] on their longer side, so a 12-megapixel
//! photo costs the agent what it can actually use rather than 10 MB of
//! tokens and upload. Animated GIFs and small images pass untouched.
//!
//! No HEIC decoder ships with Orbit: it converts with the system's own
//! tool (`sips` on macOS, libheif's `heif-convert` or ImageMagick
//! elsewhere). Without one, the photo goes as a plain file (no agent
//! reads HEIC as a picture), and the note says what to install.

use std::io::Cursor;
use std::path::Path;
use std::process::Command;

use image::{DynamicImage, ImageDecoder as _, ImageFormat as Codec, ImageReader};

/// The longest side a photo keeps.
pub const MAX_EDGE: u32 = 2048;
/// What a photo that could not be converted is sent as.
const FILE_MIME: &str = "application/octet-stream";
/// JPEG quality for scaled photos.
const JPEG_QUALITY: u8 = 85;

/// A picture as it will be sent.
#[derive(Debug)]
pub struct Prepared {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
    /// What changed or could not be done, for the composer to say.
    pub note: Option<String>,
}

pub fn is_heic(name: &str, mime: &str) -> bool {
    let ext = name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    matches!(mime, "image/heic" | "image/heif") || matches!(ext.as_str(), "heic" | "heif")
}

/// Converts and scales `data` as needed. Errors are interface copy.
pub fn prepare(name: String, mime: String, data: Vec<u8>) -> Prepared {
    let (name, mime, data, mut note) = if is_heic(&name, &mime) {
        match heic_to_jpeg(&data) {
            Ok(jpeg) => (with_extension(&name, "jpg"), "image/jpeg".to_owned(), jpeg, None),
            // Codex, Pi and ACP agents pass any `image/` attachment on as a
            // picture, which HEIC is not to them: it goes as a plain file.
            Err(why) => return Prepared { name, mime: FILE_MIME.to_owned(), data, note: Some(why) },
        }
    } else {
        (name, mime, data, None)
    };
    match scale_down(&mime, &data) {
        Ok(Some((scaled, scaled_mime))) => {
            let name = if scaled_mime == mime { name } else { with_extension(&name, extension_of(&scaled_mime)) };
            Prepared { name, mime: scaled_mime, data: scaled, note: note.take() }
        }
        Ok(None) => Prepared { name, mime, data, note },
        // Unreadable here: the agent may still read it.
        Err(_) => Prepared { name, mime, data, note },
    }
}

/// The picture scaled to [`MAX_EDGE`] and re-encoded, or `None` when it is
/// small enough (or animated) to send as it is.
fn scale_down(mime: &str, data: &[u8]) -> Result<Option<(Vec<u8>, String)>, image::ImageError> {
    let codec = match mime {
        "image/png" => Codec::Png,
        "image/jpeg" => Codec::Jpeg,
        "image/webp" => Codec::WebP,
        _ => return Ok(None),
    };
    let mut decoder = ImageReader::with_format(Cursor::new(data), codec).into_decoder()?;
    let (width, height) = decoder.dimensions();
    let too_large = data.len() as u64 > orbit_proto::MAX_IMAGE_BYTES;
    if width.max(height) <= MAX_EDGE && !too_large {
        return Ok(None);
    }
    // A phone stores a photo as the sensor saw it, with an EXIF tag saying
    // which way is up. Re-encoding drops the tag, so turn the pixels first.
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)?;
    picture.apply_orientation(orientation);
    let picture = if width.max(height) > MAX_EDGE {
        picture.resize(MAX_EDGE, MAX_EDGE, image::imageops::FilterType::CatmullRom)
    } else {
        picture
    };
    encode(&picture).map(Some)
}

/// JPEG for photos; PNG keeps a picture's transparency.
fn encode(picture: &DynamicImage) -> Result<(Vec<u8>, String), image::ImageError> {
    let mut out = Vec::new();
    if picture.color().has_alpha() {
        picture.write_to(&mut Cursor::new(&mut out), Codec::Png)?;
        Ok((out, "image/png".to_owned()))
    } else {
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY);
        picture.to_rgb8().write_with_encoder(encoder)?;
        Ok((out, "image/jpeg".to_owned()))
    }
}

fn extension_of(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        _ => "jpg",
    }
}

fn with_extension(name: &str, extension: &str) -> String {
    let stem = Path::new(name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| name.to_owned());
    format!("{stem}.{extension}")
}

/// The converters Orbit tries, in order, as (program, arguments with
/// `{in}` and `{out}`).
const CONVERTERS: &[(&str, &[&str])] = &[
    ("sips", &["-s", "format", "jpeg", "{in}", "--out", "{out}"]),
    ("heif-convert", &["-q", "90", "{in}", "{out}"]),
    ("magick", &["{in}", "{out}"]),
];

fn heic_to_jpeg(data: &[u8]) -> Result<Vec<u8>, String> {
    let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("orbit-heic-{}-{unique}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| format!("Couldn’t convert the HEIC photo: {e}"))?;
    let result = convert_in(&dir, data);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn convert_in(dir: &Path, data: &[u8]) -> Result<Vec<u8>, String> {
    let input = dir.join("photo.heic");
    let output = dir.join("photo.jpg");
    std::fs::write(&input, data).map_err(|e| format!("Couldn’t convert the HEIC photo: {e}"))?;
    for (program, args) in CONVERTERS {
        let args: Vec<String> = args
            .iter()
            .map(|a| a.replace("{in}", &input.to_string_lossy()).replace("{out}", &output.to_string_lossy()))
            .collect();
        let ran = Command::new(program).args(&args).output();
        if ran.is_ok_and(|o| o.status.success())
            && let Ok(jpeg) = std::fs::read(&output)
            && !jpeg.is_empty()
        {
            return Ok(jpeg);
        }
    }
    Err("Sent as a file, not a picture: install libheif (heif-convert) or ImageMagick so Orbit can turn HEIC photos into JPEG.".into())
}

/// The picture's size in pixels, if it can be read.
#[cfg(test)]
pub fn dimensions(data: &[u8]) -> Option<(u32, u32)> {
    use image::GenericImageView as _;
    image::load_from_memory(data).ok().map(|p| p.dimensions())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::{DynamicImage, ImageFormat, RgbImage, RgbaImage};

    use super::{MAX_EDGE, dimensions, is_heic, prepare, with_extension};

    fn png(width: u32, height: u32, alpha: bool) -> Vec<u8> {
        let picture = if alpha {
            DynamicImage::ImageRgba8(RgbaImage::new(width, height))
        } else {
            DynamicImage::ImageRgb8(RgbImage::from_pixel(width, height, image::Rgb([200, 120, 40])))
        };
        let mut out = Vec::new();
        picture.write_to(&mut Cursor::new(&mut out), ImageFormat::Png).unwrap();
        out
    }

    #[test]
    fn large_photos_shrink_to_the_longest_edge_as_jpeg() {
        let photo = prepare("shot.png".into(), "image/png".into(), png(3000, 1000, false));
        assert_eq!(photo.mime, "image/jpeg");
        assert_eq!(photo.name, "shot.jpg");
        assert_eq!(dimensions(&photo.data), Some((MAX_EDGE, 683)));
    }

    #[test]
    fn transparency_stays_png_and_small_pictures_pass_untouched() {
        let clear = prepare("logo.png".into(), "image/png".into(), png(2500, 2500, true));
        assert_eq!(clear.mime, "image/png");
        assert_eq!(dimensions(&clear.data), Some((MAX_EDGE, MAX_EDGE)));
        let small = png(400, 300, false);
        let kept = prepare("small.png".into(), "image/png".into(), small.clone());
        assert_eq!((kept.mime.as_str(), kept.data), ("image/png", small));
        // GIFs may move: never re-encoded.
        let gif = prepare("a.gif".into(), "image/gif".into(), vec![1, 2, 3]);
        assert_eq!(gif.data, vec![1, 2, 3]);
    }

    #[test]
    fn a_scaled_photo_keeps_the_way_up_its_camera_recorded() {
        use image::ImageEncoder as _;
        use image::codecs::jpeg::JpegEncoder;
        // EXIF (big-endian TIFF): one entry, Orientation (0x0112) = 6, "rotate 90° clockwise".
        let exif = [
            b'M', b'M', 0, 42, 0, 0, 0, 8, // header, first IFD at 8
            0, 1, // one entry
            0x01, 0x12, 0, 3, 0, 0, 0, 1, 0, 6, 0, 0, // Orientation, SHORT, 1, 6
            0, 0, 0, 0, // no next IFD
        ];
        let sensor = RgbImage::from_pixel(3000, 1000, image::Rgb([200, 120, 40]));
        let mut photo = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut photo, 80);
        encoder.set_exif_metadata(exif.to_vec()).unwrap();
        encoder.write_image(sensor.as_raw(), 3000, 1000, image::ExtendedColorType::Rgb8).unwrap();
        let scaled = prepare("IMG_0001.jpg".into(), "image/jpeg".into(), photo);
        assert_eq!(scaled.mime, "image/jpeg");
        assert_eq!(dimensions(&scaled.data), Some((683, MAX_EDGE)), "upright, as the phone showed it");
    }

    #[test]
    fn heic_is_recognised_by_name_or_type() {
        assert!(is_heic("IMG_0001.HEIC", "application/octet-stream"));
        assert!(is_heic("photo", "image/heif"));
        assert!(!is_heic("photo.jpg", "image/jpeg"));
        assert_eq!(with_extension("IMG_0001.HEIC", "jpg"), "IMG_0001.jpg");
        // Not a real photo: whether or not a converter is installed, it is
        // never lost, and the composer is told what happened.
        let odd = prepare("broken.heic".into(), "image/heic".into(), b"not a photo".to_vec());
        assert!(odd.note.is_some() || odd.mime == "image/jpeg");
        // Unconverted, it is a file: agents would pass `image/heic` on as a
        // picture they cannot read.
        if odd.note.is_some() {
            assert_eq!((odd.name.as_str(), odd.mime.as_str()), ("broken.heic", "application/octet-stream"));
        }
    }
}
