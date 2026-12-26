//! What a photo says about itself: when and where it was taken, and with what. Read from its Exif
//! block (JPEG, HEIC, PNG, WebP, TIFF and TIFF-based raw files) when photo search indexes it, so a
//! search can go by the day a photo was taken and the place, not only by how it looks. A photo with
//! no Exif block (a screenshot, a picture saved from a chat) has none of it, and that's fine.

use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use exif::{Exif, In, Tag, Value};
use serde::{Deserialize, Serialize};

/// The longest text kept from a field: a caption can be a whole paragraph.
const MAX_TEXT: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PhotoInfo {
    /// When it was taken, by the camera's clock: "2024-06-15 10:20:30".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken: Option<String>,
    /// Where it was taken: latitude and longitude, in degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<[f64; 2]>,
    /// The camera or phone: "Apple iPhone 15".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<String>,
    /// The lens, which says front or back on a phone: "iPhone 15 front camera 2.71mm f/2.2".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens: Option<String>,
    /// Width and height in pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixels: Option<[u32; 2]>,
    /// The app that made it or saved it last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub software: Option<String>,
    /// A caption saved in the photo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

/// Photos taken within `km` of a place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Near {
    pub latitude: f64,
    pub longitude: f64,
    pub km: f64,
}

impl Near {
    /// The default distance, wide enough for a city and the places around it.
    pub const DEFAULT_KM: f64 = 25.0;

    /// From "latitude,longitude" and a distance in km (the default when None).
    pub fn parse(place: &str, km: Option<f64>) -> Result<Self, String> {
        let bad = || format!("near is \"latitude,longitude\" in degrees, like \"15.49,73.82\", not {place:?}");
        let (latitude, longitude) = place.split_once(',').ok_or_else(bad)?;
        let latitude: f64 = latitude.trim().parse().map_err(|_| bad())?;
        let longitude: f64 = longitude.trim().parse().map_err(|_| bad())?;
        let km = km.unwrap_or(Self::DEFAULT_KM);
        if !(-90.0..=90.0).contains(&latitude) || !(-180.0..=180.0).contains(&longitude) {
            return Err(bad());
        }
        if !(km.is_finite() && km > 0.0) {
            return Err("within_km is a distance above zero".to_owned());
        }
        Ok(Self { latitude, longitude, km })
    }
}

impl PhotoInfo {
    /// Reads what the photo at `os` says about itself; nothing when it says nothing or can't be read.
    pub fn read(os: &Path) -> Self {
        File::open(os)
            .ok()
            .and_then(|file| exif::Reader::new().read_from_container(&mut BufReader::new(file)).ok())
            .map(|exif| Self::from_exif(&exif))
            .unwrap_or_default()
    }

    fn from_exif(exif: &Exif) -> Self {
        let make = text(exif, Tag::Make);
        let model = text(exif, Tag::Model);
        let camera = match (make, model) {
            // "Apple" and "iPhone 15", but Canon's model already starts with "Canon".
            (Some(make), Some(model)) if !model.to_lowercase().starts_with(&make.to_lowercase()) => {
                Some(format!("{make} {model}"))
            }
            (make, model) => model.or(make),
        };
        let pixels = match (uint(exif, Tag::PixelXDimension), uint(exif, Tag::PixelYDimension)) {
            (Some(w), Some(h)) => Some([w, h]),
            _ => uint(exif, Tag::ImageWidth).zip(uint(exif, Tag::ImageLength)).map(|(w, h)| [w, h]),
        };
        Self {
            taken: [Tag::DateTimeOriginal, Tag::DateTimeDigitized, Tag::DateTime]
                .into_iter()
                .find_map(|t| when(exif, t)),
            place: place(exif),
            camera,
            lens: text(exif, Tag::LensModel),
            pixels: pixels.filter(|[w, h]| *w > 0 && *h > 0),
            software: text(exif, Tag::Software),
            caption: text(exif, Tag::ImageDescription),
        }
    }

    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// The day it was taken.
    pub fn taken_day(&self) -> Option<chrono::NaiveDate> {
        self.taken.as_deref().and_then(|t| chrono::NaiveDate::parse_from_str(t.get(..10)?, "%Y-%m-%d").ok())
    }

    /// Whether it was taken within `near`'s distance of its place; never when it doesn't say where.
    pub fn is_near(&self, near: &Near) -> bool {
        self.place.is_some_and(|[lat, lon]| km_between(lat, lon, near.latitude, near.longitude) <= near.km)
    }

    /// One line for a person or an AI app to read: "taken 2024-06-15 10:20 · at 48.8512, 2.3512 · …".
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if let Some(taken) = &self.taken {
            parts.push(format!("taken {}", taken.get(..16).unwrap_or(taken)));
        }
        if let Some([lat, lon]) = self.place {
            parts.push(format!("at {lat:.4}, {lon:.4}"));
        }
        parts.extend(self.camera.clone());
        parts.extend(self.lens.clone());
        if let Some([w, h]) = self.pixels {
            parts.push(format!("{w}×{h}"));
        }
        if let Some(software) = &self.software {
            parts.push(format!("made with {software}"));
        }
        if let Some(caption) = &self.caption {
            parts.push(format!("caption “{caption}”"));
        }
        parts.join(" · ")
    }
}

/// The distance between two places on Earth, in km.
fn km_between(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (p1, p2) = (lat1.to_radians(), lat2.to_radians());
    let (dp, dl) = ((lat2 - lat1).to_radians(), (lon2 - lon1).to_radians());
    let a = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * 6371.0 * a.sqrt().min(1.0).asin()
}

fn text(exif: &Exif, tag: Tag) -> Option<String> {
    let Value::Ascii(values) = &exif.get_field(tag, In::PRIMARY)?.value else { return None };
    let joined = values.iter().map(|v| String::from_utf8_lossy(v).into_owned()).collect::<Vec<_>>().join(" ");
    let clean = joined.trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_owned();
    (!clean.is_empty()).then(|| clean.chars().take(MAX_TEXT).collect())
}

fn uint(exif: &Exif, tag: Tag) -> Option<u32> {
    exif.get_field(tag, In::PRIMARY)?.value.get_uint(0)
}

/// "2024:06:15 10:20:30" as "2024-06-15 10:20:30"; a camera with an unset clock writes zeros.
fn when(exif: &Exif, tag: Tag) -> Option<String> {
    let raw = text(exif, tag)?;
    let at = chrono::NaiveDateTime::parse_from_str(raw.get(..19)?, "%Y:%m:%d %H:%M:%S").ok()?;
    Some(at.format("%Y-%m-%d %H:%M:%S").to_string())
}

fn place(exif: &Exif) -> Option<[f64; 2]> {
    let degrees = |tag: Tag, reference: Tag, negative: &str| -> Option<f64> {
        let Value::Rational(dms) = &exif.get_field(tag, In::PRIMARY)?.value else { return None };
        let part = |i: usize| dms.get(i).filter(|r| r.denom != 0).map_or(0.0, |r| r.to_f64());
        let value = part(0) + part(1) / 60.0 + part(2) / 3600.0;
        let sign = if text(exif, reference).is_some_and(|r| r.eq_ignore_ascii_case(negative)) { -1.0 } else { 1.0 };
        dms.first().filter(|r| r.denom != 0).map(|_| sign * value)
    };
    let lat = degrees(Tag::GPSLatitude, Tag::GPSLatitudeRef, "S")?;
    let lon = degrees(Tag::GPSLongitude, Tag::GPSLongitudeRef, "W")?;
    // A phone that had no fix sometimes writes 0, 0: the sea off Africa, never a real photo's place.
    let real =
        lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0 && lon.abs() <= 180.0 && (lat, lon) != (0.0, 0.0);
    real.then_some([lat, lon])
}

#[cfg(test)]
mod tests {
    use super::*;
    use exif::experimental::Writer;
    use exif::{Field, Rational};

    fn ascii(tag: Tag, s: &str) -> Field {
        Field { tag, ifd_num: In::PRIMARY, value: Value::Ascii(vec![s.as_bytes().to_vec()]) }
    }

    fn dms(tag: Tag, d: u32, m: u32, s: u32) -> Field {
        let r = |num| Rational { num, denom: 1 };
        Field { tag, ifd_num: In::PRIMARY, value: Value::Rational(vec![r(d), r(m), r(s)]) }
    }

    /// A TIFF holding just these fields, the way a camera writes them.
    fn photo_with(fields: &[Field]) -> tempfile::NamedTempFile {
        let mut writer = Writer::new();
        for field in fields {
            writer.push_field(field);
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        writer.write(&mut bytes, false).expect("exif");
        let file = tempfile::Builder::new().suffix(".tif").tempfile().expect("temp");
        std::fs::write(file.path(), bytes.into_inner()).expect("write");
        file
    }

    #[test]
    fn reads_when_where_and_what_with() {
        let photo = photo_with(&[
            ascii(Tag::Make, "Apple"),
            ascii(Tag::Model, "iPhone 15"),
            ascii(Tag::LensModel, "iPhone 15 front camera 2.71mm f/2.2"),
            ascii(Tag::DateTimeOriginal, "2024:06:15 10:20:30"),
            dms(Tag::GPSLatitude, 48, 51, 0),
            ascii(Tag::GPSLatitudeRef, "N"),
            dms(Tag::GPSLongitude, 2, 21, 0),
            ascii(Tag::GPSLongitudeRef, "E"),
        ]);
        let info = PhotoInfo::read(photo.path());
        assert_eq!(info.taken.as_deref(), Some("2024-06-15 10:20:30"));
        assert_eq!(info.taken_day(), chrono::NaiveDate::from_ymd_opt(2024, 6, 15));
        assert_eq!(info.camera.as_deref(), Some("Apple iPhone 15"));
        let [lat, lon] = info.place.expect("place");
        assert!((lat - 48.85).abs() < 1e-6 && (lon - 2.35).abs() < 1e-6, "{lat}, {lon}");
        assert!(info.is_near(&Near::parse("48.86,2.34", None).expect("near")));
        assert!(!info.is_near(&Near::parse("15.49,73.82", Some(50.0)).expect("near")), "Goa is far from Paris");
        let line = info.describe();
        assert!(
            line.starts_with("taken 2024-06-15 10:20 · at 48.8500, 2.3500 · Apple iPhone 15 · iPhone 15 front"),
            "{line}"
        );
    }

    #[test]
    fn south_and_west_are_negative_and_a_model_naming_its_maker_isnt_doubled() {
        let photo = photo_with(&[
            ascii(Tag::Make, "Canon"),
            ascii(Tag::Model, "Canon EOS R6"),
            dms(Tag::GPSLatitude, 33, 52, 0),
            ascii(Tag::GPSLatitudeRef, "S"),
            dms(Tag::GPSLongitude, 151, 12, 0),
            ascii(Tag::GPSLongitudeRef, "W"),
        ]);
        let info = PhotoInfo::read(photo.path());
        assert_eq!(info.camera.as_deref(), Some("Canon EOS R6"));
        let [lat, lon] = info.place.expect("place");
        assert!(lat < 0.0 && lon < 0.0);
        assert_eq!(info.taken, None);
    }

    #[test]
    fn a_photo_that_says_nothing_has_nothing_and_unset_clocks_and_null_island_are_left_out() {
        let plain = tempfile::Builder::new().suffix(".png").tempfile().expect("temp");
        image::RgbImage::new(4, 4).save(plain.path()).expect("png");
        assert!(PhotoInfo::read(plain.path()).is_empty());
        assert!(PhotoInfo::read(Path::new("/no/such/photo.jpg")).is_empty());

        let photo = photo_with(&[
            ascii(Tag::DateTimeOriginal, "0000:00:00 00:00:00"),
            dms(Tag::GPSLatitude, 0, 0, 0),
            ascii(Tag::GPSLatitudeRef, "N"),
            dms(Tag::GPSLongitude, 0, 0, 0),
            ascii(Tag::GPSLongitudeRef, "E"),
        ]);
        let info = PhotoInfo::read(photo.path());
        assert_eq!((info.taken, info.place), (None, None));
    }

    #[test]
    fn near_takes_latitude_comma_longitude() {
        assert_eq!(Near::parse(" 15.49 , 73.82 ", Some(5.0)), Ok(Near { latitude: 15.49, longitude: 73.82, km: 5.0 }));
        assert!(Near::parse("Goa", None).is_err());
        assert!(Near::parse("95,10", None).is_err());
        assert!(Near::parse("15,73", Some(0.0)).is_err());
    }
}
