//! H.264 decoding for the live device stream: what Chromium's `VideoDecoder` does for the Electron
//! viewer. Access units arrive as Annex-B (Android's serve-emu) or as AVCC with an `avcC`
//! description (serve-sim), and leave as RGBA frames.
//!
//! macOS decodes with VideoToolbox. There is no decoder on other platforms, so [`supports_codec`]
//! answers `false` there and the stream client takes its own path: the MJPEG stream for a
//! simulator, and an error naming the codec for an emulator.

use std::sync::Arc;

/// One decoded picture, tightly packed RGBA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedPicture {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

/// The profiles VideoToolbox decodes: Baseline, Main, Extended, High, and High 10.
const SUPPORTED_PROFILES: [u8; 5] = [66, 77, 88, 100, 110];
/// H.264 level 6.2, the highest the standard defines.
const MAX_LEVEL: u8 = 62;

/// Whether this build decodes an `avc1.PPCCLL` codec string.
pub(crate) fn supports_codec(codec: &str) -> bool {
    let Some(hex) = codec.strip_prefix("avc1.").filter(|hex| hex.len() == 6 && hex.is_ascii()) else {
        return false;
    };
    let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
    let (Some(profile), Some(_), Some(level)) = (byte(0), byte(2), byte(4)) else { return false };
    cfg!(target_os = "macos") && SUPPORTED_PROFILES.contains(&profile) && (9..=MAX_LEVEL).contains(&level)
}

const NAL_IDR: u8 = 5;
const NAL_SPS: u8 = 7;
const NAL_PPS: u8 = 8;

fn nal_type(nal: &[u8]) -> Option<u8> {
    nal.first().map(|byte| byte & 0x1f)
}

/// Splits an Annex-B access unit at its `00 00 01` start codes.
fn annex_b_nals(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut at = 0;
    while at + 3 <= data.len() {
        if data[at..at + 3] == [0, 0, 1] {
            starts.push(at);
            at += 3;
        } else {
            at += 1;
        }
    }
    let nal = |(index, start): (usize, &usize)| {
        let end = starts.get(index + 1).copied().unwrap_or(data.len());
        let mut nal = &data[start + 3..end];
        // A four-byte start code's extra zero, and trailing zero bytes, belong to no NAL unit.
        while let Some(rest) = nal.strip_suffix(&[0]) {
            nal = rest;
        }
        nal
    };
    starts.iter().enumerate().map(nal).filter(|nal| !nal.is_empty()).collect()
}

/// Splits an AVCC access unit at its big-endian length prefixes; `None` for a truncated one.
fn avcc_nals(mut data: &[u8], length_size: usize) -> Option<Vec<&[u8]>> {
    let mut nals = Vec::new();
    while !data.is_empty() {
        let (prefix, rest) = data.split_at_checked(length_size)?;
        let length = prefix.iter().fold(0usize, |length, byte| (length << 8) | usize::from(*byte));
        let (nal, rest) = rest.split_at_checked(length)?;
        if !nal.is_empty() {
            nals.push(nal);
        }
        data = rest;
    }
    Some(nals)
}

/// What an `avcC` box says about its stream.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AvccDescription {
    length_size: usize,
    sps: Vec<u8>,
    pps: Vec<u8>,
}

fn parse_avcc_description(data: &[u8]) -> Option<AvccDescription> {
    fn set(data: &[u8]) -> Option<(&[u8], &[u8])> {
        let (length, rest) = data.split_at_checked(2)?;
        rest.split_at_checked(usize::from(u16::from_be_bytes([length[0], length[1]])))
    }
    if *data.first()? != 1 {
        return None;
    }
    let length_size = usize::from(*data.get(4)? & 0x03) + 1;
    let sps_count = *data.get(5)? & 0x1f;
    let mut rest = data.get(6..)?;
    let (mut sps, mut pps) = (None, None);
    for _ in 0..sps_count {
        let (nal, after) = set(rest)?;
        sps = sps.or_else(|| Some(nal.to_vec()));
        rest = after;
    }
    let (pps_count, mut rest) = rest.split_first()?;
    for _ in 0..*pps_count {
        let (nal, after) = set(rest)?;
        pps = pps.or_else(|| Some(nal.to_vec()));
        rest = after;
    }
    Some(AvccDescription { length_size, sps: sps?, pps: pps? })
}

/// Decodes one stream. Parameter sets may come from the description or in the stream itself, and
/// new ones (a fold, a rotation) start a new session.
#[derive(Default)]
pub(crate) struct H264Decoder {
    /// The AVCC length-prefix size; `None` for an Annex-B stream.
    length_size: Option<usize>,
    sps: Vec<u8>,
    pps: Vec<u8>,
    session: Option<platform::Session>,
}

impl H264Decoder {
    pub(crate) fn configure(&mut self, codec: &str, description: Option<&[u8]>) -> Result<(), String> {
        if !supports_codec(codec) {
            return Err(format!("Unsupported codec: {codec}"));
        }
        *self = Self::default();
        if let Some(description) = description {
            let parsed = parse_avcc_description(description).ok_or("The video description could not be read.")?;
            self.length_size = Some(parsed.length_size);
            self.session = Some(platform::Session::new(&parsed.sps, &parsed.pps)?);
            (self.sps, self.pps) = (parsed.sps, parsed.pps);
        }
        Ok(())
    }

    /// Decodes one access unit. `Ok(None)` for one that carries no picture.
    pub(crate) fn decode(&mut self, data: &[u8]) -> Result<Option<DecodedPicture>, String> {
        let nals = match self.length_size {
            Some(length_size) => avcc_nals(data, length_size).ok_or("The video data was cut short.")?,
            None => annex_b_nals(data),
        };
        let found = |kind| nals.iter().copied().find(|nal| nal_type(nal) == Some(kind));
        let (sps, pps) = (found(NAL_SPS).unwrap_or(&self.sps), found(NAL_PPS).unwrap_or(&self.pps));
        if self.session.is_none() || sps != self.sps || pps != self.pps {
            if sps.is_empty() || pps.is_empty() {
                return Err("The video has no parameter sets.".to_owned());
            }
            let (sps, pps) = (sps.to_vec(), pps.to_vec());
            self.session = None;
            self.session = Some(platform::Session::new(&sps, &pps)?);
            (self.sps, self.pps) = (sps, pps);
        }
        // Slices only, each with the four-byte length prefix the session was created for.
        let mut sample = Vec::with_capacity(data.len() + 16);
        for nal in nals.iter().filter(|nal| nal_type(nal).is_some_and(|kind| (1..=NAL_IDR).contains(&kind))) {
            let length = u32::try_from(nal.len()).map_err(|_| "The video data is too large.".to_owned())?;
            sample.extend_from_slice(&length.to_be_bytes());
            sample.extend_from_slice(nal);
        }
        match &self.session {
            Some(session) if !sample.is_empty() => session.decode(&sample),
            _ => Ok(None),
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    #![allow(unsafe_code, reason = "VideoToolbox, CoreMedia and CoreVideo are C APIs; the calls are confined here")]

    use std::ffi::c_void;
    use std::ptr::{null, null_mut};

    use super::DecodedPicture;

    type CfRef = *const c_void;
    type OsStatus = i32;

    /// `'BGRA'`.
    const PIXEL_FORMAT_BGRA: i32 = 0x4247_5241;
    const CF_NUMBER_SINT32: isize = 3;
    const LOCK_READ_ONLY: u64 = 1;

    /// `VTDecompressionOutputCallbackRecord`.
    #[repr(C)]
    struct OutputCallback {
        callback: extern "C" fn(*mut c_void, *mut c_void, OsStatus, u32, CfRef, CmTime, CmTime),
        refcon: *mut c_void,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CmTime {
        value: i64,
        timescale: i32,
        flags: u32,
        epoch: i64,
    }

    /// The address is all that is used of this opaque struct.
    #[repr(C)]
    struct Opaque {
        _private: [u8; 0],
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: Opaque;
        static kCFTypeDictionaryValueCallBacks: Opaque;
        fn CFRelease(value: CfRef);
        fn CFNumberCreate(allocator: CfRef, kind: isize, value: *const c_void) -> CfRef;
        fn CFDictionaryCreate(
            allocator: CfRef,
            keys: *const CfRef,
            values: *const CfRef,
            count: isize,
            key_callbacks: *const Opaque,
            value_callbacks: *const Opaque,
        ) -> CfRef;
    }

    #[link(name = "CoreMedia", kind = "framework")]
    unsafe extern "C" {
        fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
            allocator: CfRef,
            count: usize,
            sets: *const *const u8,
            sizes: *const usize,
            nal_header_length: i32,
            out: *mut CfRef,
        ) -> OsStatus;
        fn CMBlockBufferCreateWithMemoryBlock(
            allocator: CfRef,
            memory: *mut c_void,
            length: usize,
            block_allocator: CfRef,
            source: *const c_void,
            offset: usize,
            data_length: usize,
            flags: u32,
            out: *mut CfRef,
        ) -> OsStatus;
        fn CMBlockBufferReplaceDataBytes(
            source: *const c_void,
            buffer: CfRef,
            offset: usize,
            length: usize,
        ) -> OsStatus;
        fn CMSampleBufferCreateReady(
            allocator: CfRef,
            data: CfRef,
            format: CfRef,
            samples: isize,
            timing_count: isize,
            timing: *const c_void,
            size_count: isize,
            sizes: *const usize,
            out: *mut CfRef,
        ) -> OsStatus;
    }

    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        static kCVPixelBufferPixelFormatTypeKey: CfRef;
        fn CVPixelBufferLockBaseAddress(buffer: CfRef, flags: u64) -> i32;
        fn CVPixelBufferUnlockBaseAddress(buffer: CfRef, flags: u64) -> i32;
        fn CVPixelBufferGetBaseAddress(buffer: CfRef) -> *const u8;
        fn CVPixelBufferGetBytesPerRow(buffer: CfRef) -> usize;
        fn CVPixelBufferGetWidth(buffer: CfRef) -> usize;
        fn CVPixelBufferGetHeight(buffer: CfRef) -> usize;
    }

    #[link(name = "VideoToolbox", kind = "framework")]
    unsafe extern "C" {
        fn VTDecompressionSessionCreate(
            allocator: CfRef,
            format: CfRef,
            specification: CfRef,
            attributes: CfRef,
            callback: *const OutputCallback,
            out: *mut CfRef,
        ) -> OsStatus;
        fn VTDecompressionSessionDecodeFrame(
            session: CfRef,
            sample: CfRef,
            flags: u32,
            frame_refcon: *mut c_void,
            info: *mut u32,
        ) -> OsStatus;
        fn VTDecompressionSessionWaitForAsynchronousFrames(session: CfRef) -> OsStatus;
        fn VTDecompressionSessionInvalidate(session: CfRef);
    }

    /// A Core Foundation object this module owns.
    struct Owned(CfRef);

    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the reference came from a `Create` call, so this releases our own retain.
                unsafe { CFRelease(self.0) };
            }
        }
    }

    fn created(status: OsStatus, value: CfRef, what: &str) -> Result<Owned, String> {
        let value = Owned(value);
        if status == 0 && !value.0.is_null() { Ok(value) } else { Err(format!("{what} failed ({status}).")) }
    }

    /// What one decode call answers with, written by [`decoded`].
    #[derive(Default)]
    struct Answer {
        status: OsStatus,
        picture: Option<DecodedPicture>,
    }

    extern "C" fn decoded(
        _refcon: *mut c_void,
        answer: *mut c_void,
        status: OsStatus,
        _info: u32,
        image: CfRef,
        _presented: CmTime,
        _duration: CmTime,
    ) {
        // SAFETY: `answer` is the `Answer` that `Session::decode` keeps alive, and reads only after
        // this callback has returned.
        let answer = unsafe { &mut *answer.cast::<Answer>() };
        answer.status = status;
        if status == 0 && !image.is_null() {
            answer.picture = copy_picture(image);
        }
    }

    fn copy_picture(image: CfRef) -> Option<DecodedPicture> {
        // SAFETY: `image` is a live pixel buffer for the length of the output callback.
        if unsafe { CVPixelBufferLockBaseAddress(image, LOCK_READ_ONLY) } != 0 {
            return None;
        }
        // SAFETY: the buffer is locked, so its address and layout hold until it is unlocked below.
        let (base, stride, width, height) = unsafe {
            (
                CVPixelBufferGetBaseAddress(image),
                CVPixelBufferGetBytesPerRow(image),
                CVPixelBufferGetWidth(image),
                CVPixelBufferGetHeight(image),
            )
        };
        let picture = (!base.is_null() && width > 0 && height > 0 && stride >= width * 4).then(|| {
            let mut rgba = Vec::with_capacity(width * height * 4);
            for row in 0..height {
                // SAFETY: a BGRA buffer holds `height` rows of `stride` bytes, and `width * 4` fits one.
                let line = unsafe { std::slice::from_raw_parts(base.add(row * stride), width * 4) };
                rgba.extend(line.as_chunks::<4>().0.iter().flat_map(|[b, g, r, _]| [*r, *g, *b, 255]));
            }
            (rgba, width, height)
        });
        // SAFETY: balances the lock above.
        unsafe { CVPixelBufferUnlockBaseAddress(image, LOCK_READ_ONLY) };
        let (rgba, width, height) = picture?;
        Some(DecodedPicture {
            width: u32::try_from(width).ok()?,
            height: u32::try_from(height).ok()?,
            rgba: rgba.into(),
        })
    }

    /// A VideoToolbox session for one pair of parameter sets.
    pub(super) struct Session {
        format: Owned,
        session: Owned,
    }

    impl Session {
        pub(super) fn new(sps: &[u8], pps: &[u8]) -> Result<Self, String> {
            let (sets, sizes) = ([sps.as_ptr(), pps.as_ptr()], [sps.len(), pps.len()]);
            let mut format: CfRef = null();
            // SAFETY: two parameter sets with their sizes, both alive for the call, and a valid out pointer.
            let status = unsafe {
                CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    null(),
                    2,
                    sets.as_ptr(),
                    sizes.as_ptr(),
                    4,
                    &mut format,
                )
            };
            let format = created(status, format, "Reading the video format")?;

            let wanted = PIXEL_FORMAT_BGRA;
            // SAFETY: reads one `i32`, as `kCFNumberSInt32Type` says.
            let number = unsafe { CFNumberCreate(null(), CF_NUMBER_SINT32, (&raw const wanted).cast()) };
            let number = created(0, number, "Preparing the video decoder")?;
            // SAFETY: a constant CFString exported by CoreVideo.
            let key = unsafe { kCVPixelBufferPixelFormatTypeKey };
            // SAFETY: one key and one value, both CF objects, with the matching CF callbacks; the
            // dictionary retains them.
            let attributes = unsafe {
                CFDictionaryCreate(
                    null(),
                    &key,
                    &number.0,
                    1,
                    &raw const kCFTypeDictionaryKeyCallBacks,
                    &raw const kCFTypeDictionaryValueCallBacks,
                )
            };
            let attributes = created(0, attributes, "Preparing the video decoder")?;
            let callback = OutputCallback { callback: decoded, refcon: null_mut() };
            let mut session: CfRef = null();
            // SAFETY: live format and attributes; the callback record is copied by the call.
            let status = unsafe {
                VTDecompressionSessionCreate(null(), format.0, null(), attributes.0, &callback, &mut session)
            };
            let session = created(status, session, "Starting the video decoder")?;
            Ok(Self { format, session })
        }

        /// Decodes one sample of length-prefixed slices and waits for its picture.
        pub(super) fn decode(&self, sample: &[u8]) -> Result<Option<DecodedPicture>, String> {
            let mut block: CfRef = null();
            // SAFETY: a null block makes CoreMedia allocate `sample.len()` bytes of its own.
            let status = unsafe {
                CMBlockBufferCreateWithMemoryBlock(
                    null(),
                    null_mut(),
                    sample.len(),
                    null(),
                    null(),
                    0,
                    sample.len(),
                    1, // kCMBlockBufferAssureMemoryNowFlag
                    &mut block,
                )
            };
            let block = created(status, block, "Reading the video data")?;
            // SAFETY: copies `sample.len()` bytes into a block of that size.
            let status = unsafe { CMBlockBufferReplaceDataBytes(sample.as_ptr().cast(), block.0, 0, sample.len()) };
            if status != 0 {
                return Err(format!("Reading the video data failed ({status})."));
            }
            let size = sample.len();
            let mut buffer: CfRef = null();
            // SAFETY: one sample of `size` bytes in a live block and format, with no timing entries.
            let status = unsafe {
                CMSampleBufferCreateReady(null(), block.0, self.format.0, 1, 0, null(), 1, &size, &mut buffer)
            };
            let buffer = created(status, buffer, "Reading the video data")?;

            let mut answer = Answer::default();
            // SAFETY: without the asynchronous flag the callback runs before these calls return, so
            // `answer` outlives every use of its address.
            let status = unsafe {
                let status = VTDecompressionSessionDecodeFrame(
                    self.session.0,
                    buffer.0,
                    0,
                    (&raw mut answer).cast(),
                    null_mut(),
                );
                VTDecompressionSessionWaitForAsynchronousFrames(self.session.0);
                status
            };
            match [status, answer.status].into_iter().find(|status| *status != 0) {
                Some(status) => Err(format!("The video could not be decoded ({status}).")),
                None => Ok(answer.picture),
            }
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            // SAFETY: the session is live until `Owned` releases it after this.
            unsafe { VTDecompressionSessionInvalidate(self.session.0) };
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use super::DecodedPicture;

    /// There is no session on this platform; `supports_codec` refuses every stream first.
    pub(super) struct Session;

    impl Session {
        pub(super) fn new(_sps: &[u8], _pps: &[u8]) -> Result<Self, String> {
            Err("This computer cannot decode the device's video.".to_owned())
        }

        pub(super) fn decode(&self, _sample: &[u8]) -> Result<Option<DecodedPicture>, String> {
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 64×128 Baseline picture from x264, red above blue, then a P frame that repeats it.
    #[cfg(target_os = "macos")]
    const SPS: &str = "6742c01ed90411b011000003000100000300140f162e48";
    #[cfg(target_os = "macos")]
    const PPS: &str = "68cb83cb20";
    const IDR: &str = "6588840ef118a00026771c000465638000a7849c9c9d75d75d75d75d75d75cd8a00025771c0005aaa38000ae1dadadad75d75d75d75d75d75e";
    #[cfg(target_os = "macos")]
    const DELTA: &str = "419a381be086";

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len()).step_by(2).map(|at| u8::from_str_radix(&text[at..at + 2], 16).unwrap()).collect()
    }

    fn annex_b(nals: &[&str]) -> Vec<u8> {
        nals.iter().flat_map(|nal| [vec![0, 0, 0, 1], hex(nal)].concat()).collect()
    }

    #[cfg(target_os = "macos")]
    fn avcc(nals: &[&str]) -> Vec<u8> {
        let prefixed = |nal: &&str| [u32::try_from(hex(nal).len()).unwrap().to_be_bytes().to_vec(), hex(nal)].concat();
        nals.iter().flat_map(prefixed).collect()
    }

    #[cfg(target_os = "macos")]
    fn assert_red_above_blue(picture: &DecodedPicture) {
        assert_eq!((picture.width, picture.height), (64, 128));
        let pixel = |x: usize, y: usize| {
            let at = (y * 64 + x) * 4;
            [picture.rgba[at], picture.rgba[at + 1], picture.rgba[at + 2]]
        };
        let ([r, g, b], [r2, g2, b2]) = (pixel(32, 20), pixel(32, 108));
        assert!(r > 200 && g < 60 && b < 60, "the top is red: {:?}", pixel(32, 20));
        assert!(r2 < 60 && g2 < 60 && b2 > 200, "the bottom is blue: {:?}", pixel(32, 108));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_annex_b_stream_decodes_to_its_own_picture() {
        let mut decoder = H264Decoder::default();
        decoder.configure("avc1.42c01e", None).unwrap();
        assert_red_above_blue(&decoder.decode(&annex_b(&[SPS, PPS, IDR])).unwrap().unwrap());
        assert_red_above_blue(&decoder.decode(&annex_b(&[DELTA])).unwrap().unwrap());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn an_avcc_stream_decodes_with_its_description() {
        let (sps, pps) = (hex(SPS), hex(PPS));
        let mut description = vec![1, sps[1], sps[2], sps[3], 0xff, 0xe1, 0, u8::try_from(sps.len()).unwrap()];
        description.extend(&sps);
        description.extend([1, 0, u8::try_from(pps.len()).unwrap()]);
        description.extend(&pps);
        let mut decoder = H264Decoder::default();
        decoder.configure("avc1.42c01e", Some(&description)).unwrap();
        assert_red_above_blue(&decoder.decode(&avcc(&[IDR])).unwrap().unwrap());
        assert!(decoder.decode(&[0, 0, 0, 200, 1]).is_err(), "a truncated unit is refused");
    }

    #[test]
    fn bytes_that_are_not_video_are_an_error_not_a_picture() {
        let mut decoder = H264Decoder::default();
        assert!(decoder.configure("avc1.ffffff", None).is_err());
        assert!(decoder.decode(&annex_b(&[IDR])).is_err(), "a picture needs its parameter sets");
        assert!(decoder.decode(&annex_b(&["6742e01e", "68", "658884"])).is_err());
    }

    #[test]
    fn only_codecs_the_platform_decodes_are_supported() {
        for codec in ["avc1.42e01e", "avc1.4d0028", "avc1.640033"] {
            assert_eq!(supports_codec(codec), cfg!(target_os = "macos"), "{codec}");
        }
        for codec in ["avc1.ffffff", "avc1.42e0", "avc1.zzzzzz", "hvc1.1.6.L93", "avc1.42e0ff", ""] {
            assert!(!supports_codec(codec), "{codec}");
        }
    }
}
