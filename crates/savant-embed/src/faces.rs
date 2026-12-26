//! On-device face detection (YuNet, MIT) and recognition (SFace, Apache-2.0).
//! Inputs and landmarks use upright image pixels; embeddings are unit-length RGB SFace features.
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use image::{DynamicImage, RgbImage, imageops::FilterType};
use ort::{session::Session, value::Tensor};
use sha2::{Digest, Sha256};

pub const DIMS: usize = 128;
pub const MATCH: f32 = 0.363;
pub const BORDERLINE: f32 = 0.30;
const FILES: [(&str, &str, &str); 2] = [
    (
        "face_detection_yunet",
        "face_detection_yunet_2023mar.onnx",
        "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4",
    ),
    (
        "face_recognition_sface",
        "face_recognition_sface_2021dec.onnx",
        "0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79",
    ),
];
static DOWNLOAD: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug)]
pub struct Face {
    /// Left, top, width, height, in upright original pixels.
    pub bbox: [f32; 4],
    pub landmarks: [[f32; 2]; 5],
    /// Detector confidence, not a claim about identity.
    pub quality: f32,
    pub embedding: Vec<f32>,
}

pub trait FaceModel: Send {
    fn faces(&mut self, image: &DynamicImage) -> Result<Vec<Face>, String>;
}

pub fn model_dir() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("Savant/models/faces-v1"))
}

fn verified(path: &Path, expected: &str) -> bool {
    std::fs::read(path)
        .is_ok_and(|bytes| Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect::<String>() == expected)
}

/// Also checks existing files: a partial or changed model is never run.
pub fn is_downloaded(dir: &Path) -> bool {
    FILES.iter().all(|(_, name, hash)| verified(&dir.join(name), hash))
}

pub fn download(dir: &Path, progress: &mut (dyn FnMut(u64) + Send)) -> Result<(), String> {
    std::thread::scope(|s| {
        s.spawn(|| {
            use std::io::{Read, Write};
            let _guard = DOWNLOAD.lock().map_err(crate::err)?;
            std::fs::create_dir_all(dir).map_err(crate::err)?;
            let client = reqwest::blocking::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(30))
                .timeout(std::time::Duration::from_secs(600))
                .build()
                .map_err(crate::err)?;
            let mut done = 0;
            for (repo, name, hash) in FILES {
                let target = dir.join(name);
                if verified(&target, hash) {
                    continue;
                }
                let mut response = client
                    .get(format!("https://huggingface.co/opencv/{repo}/resolve/main/{name}"))
                    .send()
                    .and_then(|r| r.error_for_status())
                    .map_err(crate::err)?;
                let partial = target.with_extension("part");
                let result = (|| {
                    let mut file = std::fs::File::create(&partial).map_err(crate::err)?;
                    let mut digest = Sha256::new();
                    let mut buffer = [0; 65536];
                    let mut size = 0;
                    loop {
                        let n = response.read(&mut buffer).map_err(crate::err)?;
                        if n == 0 {
                            break;
                        }
                        size += n;
                        if size > 50 * 1024 * 1024 {
                            return Err("face model download is too large".into());
                        }
                        file.write_all(&buffer[..n]).map_err(crate::err)?;
                        digest.update(&buffer[..n]);
                        done += n as u64;
                        progress(done);
                    }
                    file.sync_all().map_err(crate::err)?;
                    drop(file);
                    if digest.finalize().iter().map(|b| format!("{b:02x}")).collect::<String>() != hash {
                        return Err(format!("{name} didn't match its expected contents"));
                    }
                    std::fs::rename(&partial, target).map_err(crate::err)
                })();
                let _ = std::fs::remove_file(partial);
                result?;
            }
            Ok(())
        })
        .join()
    })
    .map_err(|_| "face model download stopped".to_owned())?
}

pub struct Models {
    detector: Session,
    recognizer: Session,
}
impl Models {
    pub fn load(dir: &Path) -> Result<Self, String> {
        if !is_downloaded(dir) {
            return Err("the face search models aren't downloaded yet".into());
        }
        let env = crate::environment()?;
        Ok(Self {
            detector: super::session(&env, &dir.join(FILES[0].1))?,
            recognizer: super::session(&env, &dir.join(FILES[1].1))?,
        })
    }
}

impl FaceModel for Models {
    fn faces(&mut self, image: &DynamicImage) -> Result<Vec<Face>, String> {
        // The distributed ONNX graph has a fixed 640×640 input. Preserve aspect, pad black.
        let rgb = image.to_rgb8();
        let scale = 640.0 / rgb.width().max(rgb.height()).max(1) as f32;
        let small = image::imageops::resize(
            &rgb,
            (rgb.width() as f32 * scale).round().max(1.0) as u32,
            (rgb.height() as f32 * scale).round().max(1.0) as u32,
            FilterType::Triangle,
        );
        let mut pixels = vec![0.0f32; 3 * 640 * 640];
        for (x, y, p) in small.enumerate_pixels() {
            for c in 0..3 {
                pixels[c * 640 * 640 + y as usize * 640 + x as usize] = f32::from(p[2 - c]);
            }
        }
        let output = self
            .detector
            .run(ort::inputs![Tensor::from_array(([1usize, 3, 640, 640], pixels)).map_err(crate::err)?])
            .map_err(crate::err)?;
        let mut found = Vec::new();
        for stride in [8usize, 16, 32] {
            let tensor = |prefix: &str| -> Result<Vec<f32>, String> {
                let key = format!("{prefix}_{stride}");
                Ok(output[key.as_str()].try_extract_tensor::<f32>().map_err(crate::err)?.1.to_vec())
            };
            let (cls, obj, boxes, points) = (tensor("cls")?, tensor("obj")?, tensor("bbox")?, tensor("kps")?);
            let cols = 640 / stride;
            if cls.len() != cols * cols
                || obj.len() != cls.len()
                || boxes.len() != cls.len() * 4
                || points.len() != cls.len() * 10
            {
                return Err("the face detector returned an unexpected shape".into());
            }
            for i in 0..cls.len() {
                let score = (cls[i].clamp(0.0, 1.0) * obj[i].clamp(0.0, 1.0)).sqrt();
                if !score.is_finite() || score < 0.9 {
                    continue;
                }
                let (x, y, step) = ((i % cols) as f32, (i / cols) as f32, stride as f32 / scale);
                let (w, h) = (boxes[i * 4 + 2].exp() * step, boxes[i * 4 + 3].exp() * step);
                let bbox = [(x + boxes[i * 4]) * step - w / 2.0, (y + boxes[i * 4 + 1]) * step - h / 2.0, w, h];
                let landmarks = std::array::from_fn(|n| {
                    [(points[i * 10 + n * 2] + x) * step, (points[i * 10 + n * 2 + 1] + y) * step]
                });
                if bbox.iter().chain(landmarks.iter().flatten()).all(|x| x.is_finite()) {
                    found.push(Face { bbox, landmarks, quality: score, embedding: Vec::new() });
                }
            }
        }
        drop(output);
        found.sort_by(|a, b| b.quality.total_cmp(&a.quality));
        found.truncate(5000);
        let mut kept: Vec<Face> = Vec::new();
        for mut face in found {
            if kept.iter().any(|other| overlap(&face.bbox, &other.bbox) > 0.3) {
                continue;
            }
            let crop = align(&rgb, &face.landmarks)?;
            let mut pixels = vec![0.0; 3 * 112 * 112];
            for (x, y, p) in crop.enumerate_pixels() {
                for c in 0..3 {
                    pixels[c * 112 * 112 + y as usize * 112 + x as usize] = f32::from(p[c]);
                }
            }
            let output = self
                .recognizer
                .run(ort::inputs![Tensor::from_array(([1usize, 3, 112, 112], pixels)).map_err(crate::err)?])
                .map_err(crate::err)?;
            let (_, vector) = output[0].try_extract_tensor::<f32>().map_err(crate::err)?;
            if vector.len() != DIMS || vector.iter().any(|v| !v.is_finite()) || vector.iter().all(|v| *v == 0.0) {
                return Err("the face model returned an invalid face".into());
            }
            face.embedding = crate::normalized(vector);
            kept.push(face);
        }
        Ok(kept)
    }
}

fn overlap(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    let intersection = ((a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0])).max(0.0)
        * ((a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1])).max(0.0);
    intersection / (a[2] * a[3] + b[2] * b[3] - intersection).max(f32::EPSILON)
}

const TEMPLATE: [[f32; 2]; 5] =
    [[38.2946, 51.6963], [73.5318, 51.5014], [56.0252, 71.7366], [41.5493, 92.3655], [70.7299, 92.2041]];

/// Least-squares similarity transform (rotation, uniform scale, translation), inverse sampled
/// with bilinear interpolation and a black border. No reflection or face-shape warping.
fn align(image: &RgbImage, points: &[[f32; 2]; 5]) -> Result<RgbImage, String> {
    let mean =
        |p: &[[f32; 2]; 5]| [p.iter().map(|p| p[0]).sum::<f32>() / 5.0, p.iter().map(|p| p[1]).sum::<f32>() / 5.0];
    let (src, dst) = (mean(points), mean(&TEMPLATE));
    let (mut dot, mut cross, mut norm) = (0.0, 0.0, 0.0);
    for (s, d) in points.iter().zip(TEMPLATE) {
        let (x, y, u, v) = (s[0] - src[0], s[1] - src[1], d[0] - dst[0], d[1] - dst[1]);
        dot += x * u + y * v;
        cross += x * v - y * u;
        norm += x * x + y * y;
    }
    let (a, b) = (dot / norm, cross / norm);
    let det = a * a + b * b;
    if !det.is_finite() || det < 1e-12 {
        return Err("couldn't align this face".into());
    }
    Ok(RgbImage::from_fn(112, 112, |x, y| {
        let (u, v) = (x as f32 - dst[0], y as f32 - dst[1]);
        let (sx, sy) = ((a * u + b * v) / det + src[0], (-b * u + a * v) / det + src[1]);
        let (ix, iy) = (sx.floor() as i64, sy.floor() as i64);
        let (fx, fy) = (sx - sx.floor(), sy - sy.floor());
        let mut rgb = [0.0; 3];
        for (dx, dy, w) in
            [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)]
        {
            if ix + dx >= 0 && iy + dy >= 0 && ix + dx < i64::from(image.width()) && iy + dy < i64::from(image.height())
            {
                let pixel = image.get_pixel((ix + dx) as u32, (iy + dy) as u32);
                for c in 0..3 {
                    rgb[c] += f32::from(pixel[c]) * w;
                }
            }
        }
        image::Rgb(rgb.map(|v| v.round().clamp(0.0, 255.0) as u8))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn alignment_preserves_an_already_aligned_face() {
        let im = RgbImage::from_fn(112, 112, |x, y| image::Rgb([x as u8, y as u8, 100]));
        assert_eq!(align(&im, &TEMPLATE).expect("aligned"), im);
        assert!(align(&im, &[[0.0; 2]; 5]).is_err());
    }
    #[test]
    fn changed_model_files_are_never_ready() {
        let dir = tempfile::tempdir().expect("dir");
        for (_, name, _) in FILES {
            std::fs::write(dir.path().join(name), b"invalid").expect("write");
        }
        assert!(!is_downloaded(dir.path()));
    }
    /// Opt-in local fixture; never downloads models or a face photograph.
    #[test]
    fn real_cpu_models_detect_and_match_a_local_face() {
        let Some(dir) = std::env::var_os("SAVANT_FACE_MODELS").map(PathBuf::from).or_else(model_dir) else {
            return;
        };
        if !is_downloaded(&dir) {
            return;
        }
        let mut model = Models::load(&dir).expect("models");
        assert!(model.faces(&DynamicImage::new_rgb8(640, 640)).expect("blank").is_empty());
        if let Some(photo) = std::env::var_os("SAVANT_FACE_PHOTO") {
            let picture = image::open(photo).expect("fixture");
            let first = model.faces(&picture).expect("faces");
            assert!(!first.is_empty());
            let second = model.faces(&picture).expect("repeat");
            assert_eq!(first[0].embedding.len(), DIMS);
            assert!(crate::similarity(&first[0].embedding, &second[0].embedding) > 0.99);
        }
    }
}
