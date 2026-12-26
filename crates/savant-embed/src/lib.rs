//! Finding photos by what's in them. EmbeddingGemma 2 (Google DeepMind, Apache 2.0) turns a photo,
//! or a few words, into a vector; a photo whose vector points the same way as a search's is about
//! what the search says. Only its image and text parts are used, 8-bit, run on this computer with
//! ONNX Runtime: about 540 MB, downloaded once from Hugging Face and checked against the hashes
//! below before it's used.

pub mod faces;

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use image::{DynamicImage, RgbImage, imageops::FilterType};
use ort::session::Session;
use ort::value::Tensor;
use sha2::{Digest, Sha256};
use tokenizers::Tokenizer;

/// How long the vectors kept are: EmbeddingGemma 2's first 256 numbers (of 768) find photos as well
/// as all of them, at a third of the space.
pub const DIMS: usize = 256;
/// How finely a photo is looked at, in "soft tokens" (70, 140, 280…). 70 finds the right photo in
/// the top five as often as 280 does, four to six times faster.
const IMAGE_TOKENS: usize = 70;
const PATCH: usize = 16;
/// Each 3×3 block of patches becomes one soft token.
const POOL: usize = 3;
/// The longest search read, in tokens.
const MAX_QUERY_TOKENS: usize = 256;

const BOS: i64 = 2;
const EOS: i64 = 1;
const IMAGE_START: i64 = 255_999;
const IMAGE_TOKEN: i64 = 258_880;
const IMAGE_END: i64 = 258_882;
const FEATURES: usize = 512;

const REPOSITORY: &str = "onnx-community/embeddinggemma-2-ONNX";
/// The exact version downloaded, so a change upstream can't change what runs here.
const REVISION: &str = "daa72c51243991dfcaf9f9137d2c573d8f7790c0";
/// Each file: where it is in the repository, its size and its SHA-256.
const FILES: [(&str, u64, &str); 5] = [
    ("tokenizer.json", 32_170_510, "4d777ef5bdc1aa36227abdfb77c3e49e7b9c892d16e1b6bda41c393504828be4"),
    ("onnx/vision_encoder_quantized.onnx", 162_495, "bb0de2df53a2448a32dc7908a187c168c8afd514d4d6f674f7f46024875fa4e3"),
    (
        "onnx/vision_encoder_quantized.onnx_data",
        195_228_672,
        "3dabd69c0a36e9a8771ad82030dde74daa5a0e02b7047a5d3f3382b1137bab89",
    ),
    ("onnx/model_quantized.onnx", 495_165, "d06edd601f851c633a2519304cbeb8dc6170d7ceb61b436625c17fb9b6e74953"),
    ("onnx/model_quantized.onnx_data", 313_724_928, "278a7ff1248c3618e4bd11a607fc54f7bdc7778854230f3956d3f86bd9db4f3b"),
];

/// Where the model is kept on this computer (not in the drive: it's no one's data).
pub fn model_dir() -> Option<PathBuf> {
    Some(dirs::cache_dir()?.join("Savant").join("models").join(format!("embeddinggemma-2-{}", &REVISION[..8])))
}

/// How much there is to download, in bytes.
pub fn download_size() -> u64 {
    FILES.iter().map(|(_, size, _)| size).sum()
}

/// Whether every file of the model is in `dir`.
pub fn is_downloaded(dir: &Path) -> bool {
    FILES.iter().all(|(name, size, _)| fs::metadata(dir.join(name)).is_ok_and(|m| m.len() == *size))
}

/// Downloads what's missing of the model into `dir`, checking each file's hash before keeping it.
/// `progress` hears how many bytes of [`download_size`] are done.
pub fn download(dir: &Path, progress: &mut (dyn FnMut(u64) + Send)) -> Result<(), String> {
    // The HTTP client mustn't run on an async runtime's thread: give it a thread of its own.
    std::thread::scope(|scope| scope.spawn(|| download_files(dir, progress)).join())
        .map_err(|_| "the download stopped unexpectedly".to_owned())?
}

fn download_files(dir: &Path, progress: &mut (dyn FnMut(u64) + Send)) -> Result<(), String> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(None)
        .build()
        .map_err(|e| e.to_string())?;
    let mut done = 0;
    for (name, size, sha256) in FILES {
        let target = dir.join(name);
        if fs::metadata(&target).is_ok_and(|m| m.len() == size) {
            done += size;
            progress(done);
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let url = format!("https://huggingface.co/{REPOSITORY}/resolve/{REVISION}/{name}");
        let mut response = client.get(&url).send().and_then(|r| r.error_for_status()).map_err(|e| e.to_string())?;
        let partial = target.with_extension("part");
        let mut file = fs::File::create(&partial).map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 1 << 20];
        loop {
            let n = response.read(&mut buffer).map_err(|e| format!("the download broke off: {e}"))?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
            file.write_all(&buffer[..n]).map_err(|e| e.to_string())?;
            done += n as u64;
            progress(done);
        }
        drop(file);
        let got: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != sha256 {
            let _ = fs::remove_file(&partial);
            return Err(format!("{name} didn't match its expected contents; nothing was kept"));
        }
        fs::rename(&partial, &target).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// The model, loaded: turns photos and searches into vectors of [`DIMS`] numbers, each of length 1.
/// Its image part is loaded only when a photo is first indexed: a program that only searches never
/// holds it.
pub struct Embedder {
    dir: PathBuf,
    environment: ort::environment::Environment,
    vision: Option<Session>,
    model: Session,
    tokenizer: Tokenizer,
}

impl Embedder {
    pub fn load(dir: &Path) -> Result<Self, String> {
        if !is_downloaded(dir) {
            return Err("the photo search model isn't downloaded yet".into());
        }
        let environment = environment()?;
        Ok(Self {
            model: session(&environment, &dir.join("onnx/model_quantized.onnx"))?,
            tokenizer: Tokenizer::from_file(dir.join("tokenizer.json")).map_err(err)?,
            vision: None,
            environment,
            dir: dir.to_path_buf(),
        })
    }

    /// A photo's vector.
    pub fn image(&mut self, picture: &DynamicImage) -> Result<Vec<f32>, String> {
        let patches = patches(&picture.to_rgb8(), IMAGE_TOKENS);
        let count = patches.positions.len() / 2;
        if self.vision.is_none() {
            self.vision = Some(session(&self.environment, &self.dir.join("onnx/vision_encoder_quantized.onnx"))?);
        }
        let Some(vision) = self.vision.as_mut() else {
            return Err("the photo search model's image part didn't load".into());
        };
        let outputs = vision
            .run(ort::inputs![
                "pixel_values" => Tensor::from_array(([1, count, PATCH * PATCH * 3], patches.pixels)).map_err(err)?,
                "pixel_position_ids" => Tensor::from_array(([1, count, 2], patches.positions)).map_err(err)?,
            ])
            .map_err(err)?;
        let (_, features) = outputs["image_features"].try_extract_tensor::<f32>().map_err(err)?;
        let features = features.to_vec();
        drop(outputs);
        let tokens = features.len() / FEATURES;
        let mut ids = vec![BOS, IMAGE_START];
        ids.extend(std::iter::repeat_n(IMAGE_TOKEN, tokens));
        ids.extend([IMAGE_END, EOS]);
        self.embed(ids, (tokens, features))
    }

    /// A search's vector: what to look for, in a few words.
    pub fn query(&mut self, words: &str) -> Result<Vec<f32>, String> {
        let encoding = self.tokenizer.encode(format!("task: search result | query: {words}"), true).map_err(err)?;
        let mut ids: Vec<i64> = encoding.get_ids().iter().map(|&id| i64::from(id)).collect();
        if ids.len() > MAX_QUERY_TOKENS {
            ids.truncate(MAX_QUERY_TOKENS - 1);
            ids.push(EOS);
        }
        self.embed(ids, (0, Vec::new()))
    }

    fn embed(&mut self, ids: Vec<i64>, (images, features): (usize, Vec<f32>)) -> Result<Vec<f32>, String> {
        let len = ids.len();
        let none = || Tensor::from_array(([0usize, FEATURES], Vec::<f32>::new()));
        let outputs = self
            .model
            .run(ort::inputs![
                "input_ids" => Tensor::from_array(([1, len], ids)).map_err(err)?,
                "attention_mask" => Tensor::from_array(([1, len], vec![1i64; len])).map_err(err)?,
                "image_features" => Tensor::from_array(([images, FEATURES], features)).map_err(err)?,
                "video_features" => none().map_err(err)?,
                "audio_features" => none().map_err(err)?,
            ])
            .map_err(err)?;
        let (_, embedding) = outputs["sentence_embedding"].try_extract_tensor::<f32>().map_err(err)?;
        Ok(normalized(&embedding[..DIMS.min(embedding.len())]))
    }
}

/// ONNX Runtime's environment, shared by every model in the process. `ort` refuses to make a
/// second one even after the first is gone, so a model loaded again after being unloaded when
/// idle (or the face models after the photo one) would fail: it's made once and kept.
pub(crate) fn environment() -> Result<ort::environment::Environment, String> {
    static ENVIRONMENT: std::sync::Mutex<Option<ort::environment::Environment>> = std::sync::Mutex::new(None);
    let mut kept = ENVIRONMENT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(environment) = kept.as_ref() {
        return Ok(environment.clone());
    }
    let environment = ort::init().with_name("savant").build().map_err(err)?;
    *kept = Some(environment.clone());
    Ok(environment)
}

/// One part of the model, run on the CPU: the same everywhere. (ONNX Runtime would otherwise pick
/// Apple's Neural Engine through Core ML, which can't take the model's empty video and audio inputs.)
fn session(environment: &ort::environment::Environment, file: &Path) -> Result<Session, String> {
    // Half the cores at most (and no more than 4): indexing runs in the background while the
    // person uses the Mac.
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 4);
    Session::builder(environment)
        .map_err(err)?
        .with_auto_device(ort::session::builder::AutoDevicePolicy::PreferCPU)
        .map_err(err)?
        .with_intra_threads(threads)
        .map_err(err)?
        .commit_from_file(file)
        .map_err(|e| format!("couldn't load the photo search model: {e}"))
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// `v` scaled to length 1 (shortened vectors must be, to compare).
fn normalized(v: &[f32]) -> Vec<f32> {
    let length = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if length == 0.0 { v.to_vec() } else { v.iter().map(|x| x / length).collect() }
}

/// How alike two vectors of length 1 are: 1 the same, 0 unrelated.
pub fn similarity(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// A vector as bytes to keep: each number (from −1 to 1) as one signed byte.
pub fn to_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().map(|x| (x.clamp(-1.0, 1.0) * 127.0).round() as i8 as u8).collect()
}

/// A kept vector back as numbers, of length 1 again.
pub fn from_bytes(bytes: &[u8]) -> Vec<f32> {
    normalized(&bytes.iter().map(|&b| f32::from(b as i8) / 127.0).collect::<Vec<_>>())
}

struct Patches {
    /// Each 16×16 patch's pixels, row by row, red-green-blue, from 0 to 1.
    pixels: Vec<f32>,
    /// Each patch's column and row; padding is (−1, −1).
    positions: Vec<i64>,
}

/// The size a photo is shrunk (or grown) to: the largest that keeps its shape, gives at most
/// `tokens` × 9 patches, and has sides that are multiples of 48 pixels.
fn target_size(width: usize, height: usize, tokens: usize) -> (usize, usize) {
    let max_patches = tokens * POOL * POOL;
    let factor = ((max_patches * PATCH * PATCH) as f64 / (width * height).max(1) as f64).sqrt();
    let side = POOL * PATCH;
    let fit = |length: usize| ((factor * length as f64) / side as f64).floor() as usize * side;
    let (mut w, mut h) = (fit(width), fit(height));
    let longest = tokens * side;
    if h == 0 {
        h = side;
        w = (width / height.max(1) * side).min(longest);
    } else if w == 0 {
        w = side;
        h = (height / width.max(1) * side).min(longest);
    }
    (w.max(side), h.max(side))
}

/// A photo as EmbeddingGemma 2 reads it: resized, cut into 16×16 patches row by row, padded to
/// the same number of patches for every photo.
fn patches(picture: &RgbImage, tokens: usize) -> Patches {
    let (w, h) = target_size(picture.width() as usize, picture.height() as usize, tokens);
    let resized;
    let picture = if (picture.width() as usize, picture.height() as usize) == (w, h) {
        picture
    } else {
        resized = image::imageops::resize(picture, w as u32, h as u32, FilterType::CatmullRom);
        &resized
    };
    let (columns, rows) = (w / PATCH, h / PATCH);
    let total = tokens * POOL * POOL;
    let mut pixels = vec![0.0; total * PATCH * PATCH * 3];
    let mut positions = vec![-1; total * 2];
    for row in 0..rows {
        for column in 0..columns {
            let n = row * columns + column;
            for y in 0..PATCH {
                for x in 0..PATCH {
                    let pixel = picture.get_pixel((column * PATCH + x) as u32, (row * PATCH + y) as u32);
                    for c in 0..3 {
                        pixels[n * PATCH * PATCH * 3 + (y * PATCH + x) * 3 + c] = f32::from(pixel[c]) / 255.0;
                    }
                }
            }
            positions[n * 2] = column as i64;
            positions[n * 2 + 1] = row as i64;
        }
    }
    Patches { pixels, positions }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_loaded_again_get_the_same_environment() {
        // `ort` refuses a second environment for the life of the process, even once the first is
        // dropped: reloading a model after it was unloaded when idle used to fail this way.
        let first = environment().expect("first");
        drop(first);
        environment().expect("again, after the first was let go");
    }

    #[test]
    fn photos_are_sized_to_the_patch_budget_like_the_reference() {
        // The reference processor turns a 640×360 photo into 528×288 (70 tokens) and 1056×576 (280).
        assert_eq!(target_size(640, 360, 70), (528, 288));
        assert_eq!(target_size(640, 360, 280), (1056, 576));
        // A long thin strip still gets a row of patches.
        assert_eq!(target_size(5000, 10, 70), (3360, 48));
    }

    #[test]
    fn patches_go_row_by_row_and_padding_is_marked() {
        // 96×48: a 6×3 patch grid (18 patches, of 27 for 3 tokens); a red pixel at the top-left of
        // the second patch.
        let mut picture = RgbImage::new(96, 48);
        picture.put_pixel(16, 0, image::Rgb([255, 0, 0]));
        let p = patches(&picture, 3);
        assert_eq!(p.positions.len(), 27 * 2);
        assert_eq!(&p.positions[..6], &[0, 0, 1, 0, 2, 0]);
        assert_eq!(&p.positions[17 * 2..18 * 2], &[5, 2]);
        assert_eq!(&p.positions[18 * 2..19 * 2], &[-1, -1]);
        let second = PATCH * PATCH * 3;
        assert_eq!(&p.pixels[second..second + 3], &[1.0, 0.0, 0.0]);
    }

    #[test]
    fn kept_vectors_come_back_nearly_the_same() {
        let v = normalized(&[0.5, -0.25, 0.1, 0.8]);
        let back = from_bytes(&to_bytes(&v));
        assert!(similarity(&v, &back) > 0.999);
    }

    /// Runs only where the model has been downloaded (SAVANT_EMBED_MODEL=<its folder>): tests never
    /// reach the network.
    #[test]
    fn searches_find_the_photo_they_describe() {
        let Some(dir) = std::env::var_os("SAVANT_EMBED_MODEL").map(PathBuf::from) else {
            return;
        };
        let mut model = Embedder::load(&dir).expect("model");
        let mut red = RgbImage::new(320, 240);
        for pixel in red.pixels_mut() {
            *pixel = image::Rgb([220, 20, 20]);
        }
        let mut sky = RgbImage::new(320, 240);
        for (_, y, pixel) in sky.enumerate_pixels_mut() {
            *pixel = image::Rgb([90, 150, 235 - (y / 4) as u8]);
        }
        let red = model.image(&DynamicImage::ImageRgb8(red)).expect("red");
        let sky = model.image(&DynamicImage::ImageRgb8(sky)).expect("sky");
        let query = model.query("a plain red square").expect("query");
        assert_eq!(red.len(), DIMS);
        assert!(similarity(&query, &red) > similarity(&query, &sky));
    }
}
