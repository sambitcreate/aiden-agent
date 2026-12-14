//! H.264 MP4 browser recordings (`video/mp4;codecs=avc1.42E01E`, the first type service.ts's
//! recorder asks MediaRecorder for). Electron ships H.264, so its MediaRecorder writes the MP4
//! the phones and the desktop player decode. CEF ships no proprietary codecs (its MediaRecorder
//! only offers VP9/AV1), so on macOS the engine encodes the tab's painted frames itself through
//! AVFoundation's `AVAssetWriter` (VideoToolbox H.264, Baseline, one key frame per second as
//! `videoKeyFrameIntervalDuration: 1000`, 4 Mbit/s as `videoBitsPerSecond`). Platforms without it
//! fall back to the recorder page's WebM, as service.ts falls back when `isTypeSupported` fails.

use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::time::Duration;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor, AVAssetWriterStatus, AVFileTypeMPEG4,
    AVMediaTypeVideo, AVVideoAverageBitRateKey, AVVideoCodecKey, AVVideoCodecTypeH264, AVVideoCompressionPropertiesKey,
    AVVideoHeightKey, AVVideoMaxKeyFrameIntervalDurationKey, AVVideoProfileLevelH264BaselineAutoLevel,
    AVVideoProfileLevelKey, AVVideoWidthKey,
};
use objc2_core_media::CMTime;
use objc2_core_video::{
    CVPixelBuffer, CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress,
    CVPixelBufferLockFlags, CVPixelBufferPool, CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey,
    kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

/// `videoBitsPerSecond` in service.ts.
const BITS_PER_SECOND: i32 = 4_000_000;

/// One BGRA frame: `width * height * 4` bytes, rows tightly packed.
pub struct BgraFrame<'a> {
    pub bgra: &'a [u8],
    pub width: u32,
    pub height: u32,
}

/// A running H.264 MP4 encode into a temporary file.
pub struct Mp4Writer {
    writer: Retained<AVAssetWriter>,
    input: Retained<AVAssetWriterInput>,
    adaptor: Retained<AVAssetWriterInputPixelBufferAdaptor>,
    path: PathBuf,
    width: u32,
    height: u32,
    /// The newest presentation time appended, in milliseconds (times must rise strictly).
    last_ms: Option<i64>,
    /// The newest frame, scaled: `finish` repeats it at the stop time so the video lasts as long
    /// as the recording did.
    last_frame: Vec<u8>,
}

fn ns_key(key: Option<&'static NSString>) -> Result<&'static NSString, String> {
    key.ok_or_else(|| "AVFoundation is missing a video settings key.".to_owned())
}

fn dictionary(keys: &[&NSString], values: &[&AnyObject]) -> Retained<NSDictionary<NSString, AnyObject>> {
    NSDictionary::from_slices(keys, values)
}

/// H.264 needs even dimensions.
pub fn even_size(width: u32, height: u32) -> (u32, u32) {
    ((width.max(2)) & !1, (height.max(2)) & !1)
}

impl Mp4Writer {
    /// Starts an MP4 at `path` (replaced if present) for `width x height` frames.
    pub fn start(path: &Path, width: u32, height: u32) -> Result<Self, String> {
        let (width, height) = even_size(width, height);
        std::fs::remove_file(path).ok();
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        // SAFETY: AVFoundation's string constants are immutable statics; every object passed is
        // live for the call, and the writer/input/adaptor are used from this one thread.
        unsafe {
            let file_type = AVFileTypeMPEG4.ok_or("AVFoundation has no MPEG-4 file type.")?;
            let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&url, file_type)
                .map_err(|error| format!("The MP4 writer could not start: {}", error.localizedDescription()))?;
            let bitrate = NSNumber::new_i32(BITS_PER_SECOND);
            let key_interval = NSNumber::new_f64(1.0);
            let compression = dictionary(
                &[
                    ns_key(AVVideoAverageBitRateKey)?,
                    ns_key(AVVideoMaxKeyFrameIntervalDurationKey)?,
                    ns_key(AVVideoProfileLevelKey)?,
                ],
                &[&bitrate, &key_interval, ns_key(AVVideoProfileLevelH264BaselineAutoLevel)?],
            );
            let w = NSNumber::new_u32(width);
            let h = NSNumber::new_u32(height);
            let codec = AVVideoCodecTypeH264.ok_or("AVFoundation has no H.264 codec.")?;
            let settings = dictionary(
                &[
                    ns_key(AVVideoCodecKey)?,
                    ns_key(AVVideoWidthKey)?,
                    ns_key(AVVideoHeightKey)?,
                    ns_key(AVVideoCompressionPropertiesKey)?,
                ],
                &[codec, &w, &h, &compression],
            );
            let media = AVMediaTypeVideo.ok_or("AVFoundation has no video media type.")?;
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(media, Some(&settings));
            input.setExpectsMediaDataInRealTime(true);
            if !writer.canAddInput(&input) {
                return Err("The MP4 writer refused the H.264 track.".to_owned());
            }
            writer.addInput(&input);
            let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
            // SAFETY: the CoreVideo keys are immutable `CFString` statics, toll-free bridged to
            // `NSString`.
            let cf_key = |key: &'static objc2_core_foundation::CFString| &*(std::ptr::from_ref(key).cast::<NSString>());
            let attributes = dictionary(
                &[
                    cf_key(kCVPixelBufferPixelFormatTypeKey),
                    cf_key(kCVPixelBufferWidthKey),
                    cf_key(kCVPixelBufferHeightKey),
                ],
                &[&format, &w, &h],
            );
            let adaptor =
                AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
                    &input,
                    Some(&attributes),
                );
            if !writer.startWriting() {
                let reason = writer.error().map(|e| e.localizedDescription().to_string()).unwrap_or_default();
                return Err(format!("The MP4 writer could not start: {reason}"));
            }
            writer.startSessionAtSourceTime(CMTime::new(0, 1000));
            Ok(Self {
                writer,
                input,
                adaptor,
                path: path.to_owned(),
                width,
                height,
                last_ms: None,
                last_frame: vec![255; (width * height * 4) as usize],
            })
        }
    }

    /// The encoded size (even) frames are scaled to.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Bytes on disk so far (the 128 MB cap reads this).
    pub fn bytes_written(&self) -> u64 {
        std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0)
    }

    /// Appends `frame` (any size, scaled to the video's) at `at` since the recording started.
    /// A frame the encoder is not ready for is dropped, as a real-time capture drops it.
    pub fn push(&mut self, frame: Option<BgraFrame<'_>>, at: Duration) -> Result<(), String> {
        if let Some(frame) = frame {
            self.last_frame = scale_bgra(&frame, self.width, self.height);
        }
        self.append_last(at)
    }

    fn append_last(&mut self, at: Duration) -> Result<(), String> {
        let ms = i64::try_from(at.as_millis()).unwrap_or(i64::MAX);
        let ms = match self.last_ms {
            Some(last) if ms <= last => last + 1,
            _ => ms,
        };
        // SAFETY: the writer, input and adaptor are live; the pixel buffer comes from the
        // adaptor's own pool, is locked while written, and stays alive for the append.
        unsafe {
            if self.writer.status() != AVAssetWriterStatus::Writing {
                return Err(self.failure("The MP4 writer stopped"));
            }
            if !self.input.isReadyForMoreMediaData() {
                return Ok(());
            }
            let pool = self.adaptor.pixelBufferPool().ok_or("The MP4 writer has no pixel buffer pool.")?;
            let mut out: *mut CVPixelBuffer = std::ptr::null_mut();
            let status = CVPixelBufferPool::create_pixel_buffer(None, &pool, NonNull::from(&mut out));
            let buffer =
                NonNull::new(out).filter(|_| status == 0).ok_or("The MP4 writer could not get a frame buffer.")?;
            let buffer = objc2_core_foundation::CFRetained::from_raw(buffer);
            CVPixelBufferLockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
            let base = CVPixelBufferGetBaseAddress(&buffer).cast::<u8>();
            let stride = CVPixelBufferGetBytesPerRow(&buffer);
            let row = self.width as usize * 4;
            if !base.is_null() && stride >= row {
                for y in 0..self.height as usize {
                    std::ptr::copy_nonoverlapping(self.last_frame.as_ptr().add(y * row), base.add(y * stride), row);
                }
            }
            CVPixelBufferUnlockBaseAddress(&buffer, CVPixelBufferLockFlags(0));
            if !self.adaptor.appendPixelBuffer_withPresentationTime(&buffer, CMTime::new(ms, 1000)) {
                return Err(self.failure("The video encoder failed"));
            }
        }
        self.last_ms = Some(ms);
        Ok(())
    }

    fn failure(&self, what: &str) -> String {
        // SAFETY: `error` reads a property of the live writer.
        let reason = unsafe { self.writer.error() }.map(|e| e.localizedDescription().to_string()).unwrap_or_default();
        if reason.is_empty() { format!("{what}.") } else { format!("{what}: {reason}") }
    }

    /// Ends the video at `at` (the last frame held until then) and returns the MP4's bytes. The
    /// temporary file is removed.
    pub fn finish(mut self, at: Duration) -> Result<Vec<u8>, String> {
        // The stop time carries the last frame, so the video is as long as the recording; an
        // encoder that is momentarily busy gets a short grace before the final frame.
        for _ in 0..50 {
            // SAFETY: reads a property of the live input.
            if unsafe { self.input.isReadyForMoreMediaData() } {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let appended = self.append_last(at);
        // SAFETY: the input and writer are live; `finishWriting` blocks this thread until the
        // file is complete (the engine thread holds no AVFoundation callback it waits on).
        let finished = unsafe {
            self.input.markAsFinished();
            #[allow(deprecated, reason = "the synchronous form; the engine thread can wait")]
            self.writer.finishWriting()
        };
        let bytes = if finished && appended.is_ok() {
            std::fs::read(&self.path).map_err(|error| format!("The MP4 could not be read: {error}"))
        } else {
            Err(appended.err().unwrap_or_else(|| self.failure("The MP4 writer could not finish")))
        };
        std::fs::remove_file(&self.path).ok();
        bytes
    }

    /// Abandons the video (its tab closed).
    pub fn cancel(self) {
        // SAFETY: the writer is live.
        unsafe { self.writer.cancelWriting() };
        std::fs::remove_file(&self.path).ok();
    }
}

/// Nearest-neighbour scale of `frame` into a tightly packed `width x height` BGRA buffer.
fn scale_bgra(frame: &BgraFrame<'_>, width: u32, height: u32) -> Vec<u8> {
    let mut out = vec![255u8; (width * height * 4) as usize];
    if frame.width == 0 || frame.height == 0 || frame.bgra.len() < (frame.width * frame.height * 4) as usize {
        return out;
    }
    for y in 0..height as usize {
        let sy = y * frame.height as usize / height as usize;
        for x in 0..width as usize {
            let sx = x * frame.width as usize / width as usize;
            let from = (sy * frame.width as usize + sx) * 4;
            let to = (y * width as usize + x) * 4;
            out[to..to + 3].copy_from_slice(&frame.bgra[from..from + 3]);
            out[to + 3] = 255;
        }
    }
    out
}

/// Decodes the first video frame of the movie at `path` with AVFoundation (the decoder the
/// desktop player and the phones use) and returns its pixel size: `video.onloadeddata`'s
/// `videoWidth`/`videoHeight` in the TS case.
pub fn decoded_video_size(path: &Path) -> Option<(u32, u32)> {
    use objc2_av_foundation::{AVAssetReader, AVAssetReaderTrackOutput, AVURLAsset};
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    // SAFETY: every object is created and used on this thread and outlives its calls.
    unsafe {
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        #[allow(deprecated, reason = "the synchronous track list of a local file")]
        let tracks = asset.tracksWithMediaType(AVMediaTypeVideo?);
        let track = tracks.firstObject()?;
        let reader = AVAssetReader::assetReaderWithAsset_error(&asset).ok()?;
        let format = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let key = &*(std::ptr::from_ref(kCVPixelBufferPixelFormatTypeKey).cast::<NSString>());
        let settings = dictionary(&[key], &[&format]);
        let output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(&track, Some(&settings));
        reader.addOutput(&output);
        if !reader.startReading() {
            return None;
        }
        let sample = output.copyNextSampleBuffer()?;
        let image = sample.image_buffer()?;
        let width = objc2_core_video::CVPixelBufferGetWidth(&image);
        let height = objc2_core_video::CVPixelBufferGetHeight(&image);
        reader.cancelReading();
        Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?))
    }
}
