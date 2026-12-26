//! The macOS side: Vision, CoreGraphics, ImageIO and Speech.

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use block2::RcBlock;
use objc2::AllocAnyThread;
use objc2::rc::autoreleasepool;
use objc2_av_foundation::{AVMediaTypeAudio, AVURLAsset};
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFMutableData, CFNumber, CFRetained, CFString, CFType, CFURL, CGFloat, CGPoint,
    CGRect, CGSize,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGDataProvider, CGImage,
    CGImageAlphaInfo, CGPDFBox, CGPDFDocument, CGPDFPage,
};
use objc2_foundation::{NSArray, NSData, NSDictionary, NSError, NSOperationQueue, NSURL};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageDestinationLossyCompressionQuality,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceThumbnailMaxPixelSize,
};
use objc2_speech::{
    SFSpeechRecognitionResult, SFSpeechRecognizer, SFSpeechRecognizerAuthorizationStatus, SFSpeechURLRecognitionRequest,
};
use objc2_vision::{VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel};

/// Scans are drawn at about this resolution for reading.
const SCAN_DPI: CGFloat = 200.0;
/// …and at most this many pixels on a page's longest side.
const MAX_SCAN_SIDE: CGFloat = 3000.0;

/// Runs Vision's text recognition with `handler` (which holds the picture).
fn recognize(handler: &VNImageRequestHandler) -> Result<String, String> {
    let request = VNRecognizeTextRequest::new();
    request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
    request.setUsesLanguageCorrection(true);
    request.setAutomaticallyDetectsLanguage(true);
    let as_request: &VNRequest = &request;
    handler
        .performRequests_error(&NSArray::from_slice(&[as_request]))
        .map_err(|e| format!("Vision couldn't read it: {}", e.localizedDescription()))?;
    let mut lines = Vec::new();
    for observation in request.results().iter().flat_map(|results| results.iter()) {
        if let Some(best) = observation.topCandidates(1).firstObject() {
            lines.push(best.string().to_string());
        }
    }
    Ok(lines.join("\n"))
}

pub(crate) fn picture_text(bytes: &[u8]) -> Result<String, String> {
    autoreleasepool(|_| {
        let data = NSData::with_bytes(bytes);
        let handler =
            VNImageRequestHandler::initWithData_options(VNImageRequestHandler::alloc(), &data, &NSDictionary::new());
        recognize(&handler)
    })
}

pub(crate) fn pdf_page_text(pdf: &[u8], max_pages: usize) -> Result<String, String> {
    autoreleasepool(|_| {
        let data = CFData::from_bytes(pdf);
        let provider = CGDataProvider::with_cf_data(Some(&data)).ok_or("couldn't read the PDF")?;
        let document = CGPDFDocument::with_provider(Some(&provider)).ok_or("couldn't read the PDF")?;
        let mut pages = Vec::new();
        for number in 1..=CGPDFDocument::number_of_pages(Some(&document)).min(max_pages) {
            let Some(image) = CGPDFDocument::page(Some(&document), number).and_then(|page| draw(&page)) else {
                continue;
            };
            let options = NSDictionary::new();
            // SAFETY: `image` is a live CGImage and the options dictionary is empty.
            let handler = unsafe {
                VNImageRequestHandler::initWithCGImage_options(VNImageRequestHandler::alloc(), &image, &options)
            };
            let text = recognize(&handler)?;
            if !text.trim().is_empty() {
                pages.push(text);
            }
        }
        Ok(pages.join("\n\n"))
    })
}

/// A PDF page drawn on white, as a picture.
fn draw(page: &CGPDFPage) -> Option<CFRetained<CGImage>> {
    let rect = CGPDFPage::box_rect(Some(page), CGPDFBox::MediaBox);
    let longest = rect.size.width.max(rect.size.height);
    if longest <= 0.0 {
        return None;
    }
    let scale = (SCAN_DPI / 72.0).min(MAX_SCAN_SIDE / longest);
    let (width, height) = ((rect.size.width * scale).ceil(), (rect.size.height * scale).ceil());
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: a null data pointer asks CoreGraphics to allocate (and own) the bitmap; 8-bit RGB
    // with an unused fourth byte is a combination it supports, and 0 lets it pick the row size.
    let context = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            width as usize,
            height as usize,
            8,
            0,
            Some(&space),
            CGImageAlphaInfo::NoneSkipLast.0,
        )
    }?;
    CGContext::set_rgb_fill_color(Some(&context), 1.0, 1.0, 1.0, 1.0);
    CGContext::fill_rect(Some(&context), CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height)));
    CGContext::scale_ctm(Some(&context), scale, scale);
    CGContext::translate_ctm(Some(&context), -rect.origin.x, -rect.origin.y);
    CGContext::draw_pdf_page(Some(&context), Some(page));
    CGBitmapContextCreateImage(Some(&context))
}

pub(crate) fn jpeg(path: &Path, max_side: u32) -> Result<Vec<u8>, String> {
    autoreleasepool(|_| {
        let url = CFURL::from_file_path(path).ok_or("not a file")?;
        // SAFETY: no options are passed.
        let source = unsafe { CGImageSource::with_url(&url, None) }.ok_or("macOS couldn't open the picture")?;
        let side = CFNumber::new_i32(i32::try_from(max_side).unwrap_or(i32::MAX));
        let yes: &CFType = CFBoolean::new(true);
        // SAFETY: these are constant strings ImageIO exports; reading them is always sound.
        let keys = unsafe {
            [
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceThumbnailMaxPixelSize,
            ]
        };
        let options = CFDictionary::<CFString, CFType>::from_slices(&keys, &[yes, yes, &side]);
        // SAFETY: the options hold the types ImageIO documents for these keys (two booleans and
        // a number).
        let image = unsafe { source.thumbnail_at_index(0, Some(options.as_opaque())) }
            .ok_or("macOS couldn't draw the picture")?;
        let data = CFMutableData::new(None, 0).ok_or("out of memory")?;
        let jpeg = CFString::from_static_str("public.jpeg");
        // SAFETY: `data` is a live mutable data object, "public.jpeg" a type ImageIO writes, and
        // there are no options.
        let destination =
            unsafe { CGImageDestination::with_data(&data, &jpeg, 1, None) }.ok_or("macOS couldn't write a JPEG")?;
        let quality = CFNumber::new_f64(0.82);
        // SAFETY: as above, a constant string ImageIO exports.
        let quality_key = unsafe { kCGImageDestinationLossyCompressionQuality };
        let properties = CFDictionary::<CFString, CFType>::from_slices(&[quality_key], &[&quality]);
        // SAFETY: `image` is live, and the quality property is a number from 0 to 1 as documented.
        let written = unsafe {
            destination.add_image(&image, Some(properties.as_opaque()));
            destination.finalize()
        };
        if !written {
            return Err("macOS couldn't write a JPEG".into());
        }
        Ok(data.to_vec())
    })
}

pub(crate) fn speech_allowed() -> bool {
    // SAFETY: a class method with no arguments; it only reads the permission.
    unsafe { SFSpeechRecognizer::authorizationStatus() == SFSpeechRecognizerAuthorizationStatus::Authorized }
}

pub(crate) fn speech_undecided() -> bool {
    // SAFETY: a class method with no arguments; it only reads the permission.
    unsafe { SFSpeechRecognizer::authorizationStatus() == SFSpeechRecognizerAuthorizationStatus::NotDetermined }
}

pub(crate) fn ask_speech_permission(timeout: Duration) -> bool {
    let (send, receive) = mpsc::channel();
    let handler = RcBlock::new(move |status: SFSpeechRecognizerAuthorizationStatus| {
        let _ = send.send(status == SFSpeechRecognizerAuthorizationStatus::Authorized);
    });
    // SAFETY: the handler is a live block of the documented type; macOS calls it once, on a queue of
    // its choosing, which the channel hands back to this thread.
    unsafe { SFSpeechRecognizer::requestAuthorization(&handler) };
    receive.recv_timeout(timeout).unwrap_or(false)
}

pub(crate) fn transcript(path: &Path, timeout: Duration) -> Result<Option<String>, String> {
    if !speech_allowed() {
        return Ok(None);
    }
    autoreleasepool(|_| {
        // SAFETY: creating a recognizer for the user's language takes no arguments.
        let recognizer = unsafe { SFSpeechRecognizer::new() };
        // SAFETY: plain property reads on a live recognizer.
        let (available, on_device) = unsafe { (recognizer.isAvailable(), recognizer.supportsOnDeviceRecognition()) };
        // Never send a recording to Apple's servers: on this Mac, or not at all.
        if !available || !on_device {
            return Ok(None);
        }
        // Answers come on this queue, not the main thread (which a server or command never runs).
        let queue = NSOperationQueue::new();
        // SAFETY: `queue` is a live operation queue, kept alive by the recognizer.
        unsafe { recognizer.setQueue(&queue) };
        let url = NSURL::from_file_path(path).ok_or("not a file")?;
        if !has_readable_audio(&url) {
            return Ok(Some(String::new()));
        }
        // SAFETY: `url` is a live file URL.
        let request =
            unsafe { SFSpeechURLRecognitionRequest::initWithURL(SFSpeechURLRecognitionRequest::alloc(), &url) };
        // SAFETY: plain property writes on a live request, before it's used.
        unsafe {
            request.setRequiresOnDeviceRecognition(true);
            request.setShouldReportPartialResults(false);
            request.setAddsPunctuation(true);
        }
        let (send, receive) = mpsc::channel::<Result<String, String>>();
        let handler = RcBlock::new(move |result: *mut SFSpeechRecognitionResult, error: *mut NSError| {
            // SAFETY: Speech passes a valid result or error (or null) that lives for this call.
            if let Some(result) = unsafe { result.as_ref() } {
                // SAFETY: reads on the live result.
                if unsafe { result.isFinal() } {
                    // SAFETY: a final result always has a best transcription; reads on live objects.
                    let text = unsafe { result.bestTranscription().formattedString() };
                    let _ = send.send(Ok(text.to_string()));
                }
            // SAFETY: as above, the error is valid (or null) for this call.
            } else if let Some(error) = unsafe { error.as_ref() } {
                // No speech in it is an answer, not a failure.
                let message = error.localizedDescription().to_string();
                let _ = send.send(if message.to_lowercase().contains("no speech") {
                    Ok(String::new())
                } else {
                    Err(message)
                });
            }
        });
        // SAFETY: the request and handler are live; the task keeps what it needs until it ends.
        let task = unsafe { recognizer.recognitionTaskWithRequest_resultHandler(&request, &handler) };
        match receive.recv_timeout(timeout) {
            Ok(result) => result.map(Some),
            Err(_) => {
                // SAFETY: cancelling a live task is always allowed.
                unsafe { task.cancel() };
                Err("the recording took too long to transcribe".into())
            }
        }
    })
}

/// Whether Speech can read the recording's sound. Speech hands the file to an audio reader that
/// throws an Objective-C exception, which ends the whole app, for a file with no sound it can
/// decode (a silent screen recording, a copy-protected song), so that's checked first.
fn has_readable_audio(url: &NSURL) -> bool {
    // SAFETY: `url` is a live file URL, and no options are passed.
    let asset = unsafe { AVURLAsset::URLAssetWithURL_options(url, None) };
    // SAFETY: a constant AVFoundation defines.
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
        return false;
    };
    // The synchronous form is fine: transcription never runs on the main thread.
    #[allow(deprecated)]
    // SAFETY: a plain read on a live asset.
    let tracks = unsafe { asset.tracksWithMediaType(audio) };
    // SAFETY: plain reads on the live asset and its tracks.
    unsafe {
        !asset.hasProtectedContent() && tracks.count() > 0 && tracks.iter().all(|t| t.isPlayable() && t.isDecodable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-page PDF with `words` drawn in Helvetica.
    fn pdf(words: &str) -> Vec<u8> {
        let stream = format!("BT /F1 28 Tf 40 80 Td ({words}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 500 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (n, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{object}\nendobj\n", n + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for offset in offsets {
            out.extend(format!("{offset:010} 00000 n \n").bytes());
        }
        out.extend(
            format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).bytes(),
        );
        out
    }

    #[test]
    fn vision_reads_the_words_on_a_page() {
        let text = pdf_page_text(&pdf("Invoice 8573 for Acme"), 5).expect("read");
        assert!(text.contains("Invoice 8573"), "{text:?}");
    }

    #[test]
    fn any_picture_becomes_a_small_jpeg() {
        // A 4x2 BMP, bottom row first, padded rows of 3-byte pixels.
        let (width, height) = (4u32, 2u32);
        let row = (width * 3).div_ceil(4) * 4;
        let mut bmp = b"BM".to_vec();
        bmp.extend((54 + row * height).to_le_bytes());
        bmp.extend([0; 4]);
        bmp.extend(54u32.to_le_bytes());
        bmp.extend(40u32.to_le_bytes());
        bmp.extend(width.to_le_bytes());
        bmp.extend(height.to_le_bytes());
        bmp.extend(1u16.to_le_bytes());
        bmp.extend(24u16.to_le_bytes());
        bmp.extend([0; 24]);
        bmp.extend(std::iter::repeat_n(200u8, (row * height) as usize));
        let path = std::env::temp_dir().join(format!("savant-apple-{}.bmp", std::process::id()));
        std::fs::write(&path, &bmp).expect("write");
        let jpeg = jpeg(&path, 2).expect("jpeg");
        let _ = std::fs::remove_file(&path);
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
    }
}
