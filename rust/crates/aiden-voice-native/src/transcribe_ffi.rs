//! transcribe.cpp through its C ABI: the same `libtranscribe` the Electron speech worker loads
//! through the `transcribe-cpp` 0.5.2 binding (koffi). Struct layouts and enum values are the
//! binding's captured ones (`dist/_generated.js`, header hash `d550d6960224e260`); like the
//! binding's `verifyLayouts`, the loaded library's struct sizes are checked against them before
//! anything is built, so a skewed library reports the engine unavailable instead of corrupting
//! memory.

#![allow(unsafe_code, reason = "the speech engine is a C library; every call is behind this module's safe types")]

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aiden_voice::local_speech::transcribe_cpp::{
    StreamFeedText, TranscribeCppError, TranscribeCppModule, TranscribeModelHandle, TranscribeRunOptions,
    TranscribeRunOutput, TranscribeSessionHandle, TranscribeStreamHandle, TranscribeStreamOptions,
};
use libloading::Library;

const OK: c_int = 0;
const ERR_ABORTED: c_int = 13;

/// `transcribe_abi_struct` ids and the sizes the 0.5.2 header captured (`ABI_STRUCT_IDS`,
/// `STRUCT_LAYOUT`).
const MODEL_LOAD_PARAMS: (c_int, usize) = (0, 32);
const SESSION_PARAMS: (c_int, usize) = (1, 24);
const RUN_PARAMS: (c_int, usize) = (2, 104);
const STREAM_PARAMS: (c_int, usize) = (3, 24);
const STREAM_UPDATE: (c_int, usize) = (9, 48);
const STREAM_TEXT: (c_int, usize) = (10, 64);

const BACKEND_AUTO: i32 = 0;
const BACKEND_CPU: i32 = 1;
const TIMESTAMPS_NONE: i32 = 0;
const TIMESTAMPS_AUTO: i32 = 1;
const STREAM_COMMIT_AUTO: i32 = 0;
const FEATURE_VOCABULARY: c_int = 7;
const FEATURE_CONTEXT_PROMPT: c_int = 8;

type Status = c_int;
type Handle = *mut c_void;

/// The library's entry points, resolved once; the `Library` stays loaded while any handle lives.
struct Api {
    _library: Library,
    abi_struct_size: unsafe extern "C" fn(c_int) -> usize,
    status_string: unsafe extern "C" fn(c_int) -> *const c_char,
    init_backends: unsafe extern "C" fn(*const c_char) -> Status,
    init_backends_default: unsafe extern "C" fn() -> Status,
    device_count: unsafe extern "C" fn() -> c_int,
    model_load_params_init: unsafe extern "C" fn(*mut u8),
    model_load_file: unsafe extern "C" fn(*const c_char, *const u8, *mut Handle) -> Status,
    model_free: unsafe extern "C" fn(Handle),
    model_backend: unsafe extern "C" fn(Handle) -> *const c_char,
    model_supports: unsafe extern "C" fn(Handle, c_int) -> bool,
    session_params_init: unsafe extern "C" fn(*mut u8),
    session_init: unsafe extern "C" fn(Handle, *const u8, *mut Handle) -> Status,
    session_free: unsafe extern "C" fn(Handle),
    run_params_init: unsafe extern "C" fn(*mut u8),
    run: unsafe extern "C" fn(Handle, *const f32, c_int, *const u8) -> Status,
    full_text: unsafe extern "C" fn(Handle) -> *const c_char,
    detected_language: unsafe extern "C" fn(Handle) -> *const c_char,
    stream_params_init: unsafe extern "C" fn(*mut u8),
    stream_begin: unsafe extern "C" fn(Handle, *const u8, *const u8) -> Status,
    stream_feed: unsafe extern "C" fn(Handle, *const f32, c_int, *mut u8) -> Status,
    stream_finalize: unsafe extern "C" fn(Handle, *mut u8) -> Status,
    stream_get_text: unsafe extern "C" fn(Handle, *mut u8) -> Status,
    stream_text_init: unsafe extern "C" fn(*mut u8),
    stream_update_init: unsafe extern "C" fn(*mut u8),
    stream_reset: unsafe extern "C" fn(Handle),
}

macro_rules! symbol {
    ($library:expr, $name:literal) => {{
        // SAFETY: the symbol's type is the prototype the 0.5.2 binding declares for it
        // (`_generated.js`), and the copied fn pointer never outlives the `Library`, which `Api`
        // owns for as long as any copy can be called.
        let symbol = unsafe { $library.get(concat!($name, "\0").as_bytes()) }
            .map_err(|e| format!("{} is missing from the native library: {e}", $name))?;
        *symbol
    }};
}

impl Api {
    fn load(path: &Path) -> Result<Self, String> {
        // SAFETY: loading runs the library's initializers; libtranscribe is the vendored
        // transcribe.cpp build the Electron app also loads, whose initializers only register the
        // ggml backends.
        let library = unsafe { Library::new(path) }.map_err(|e| e.to_string())?;
        Ok(Self {
            abi_struct_size: symbol!(library, "transcribe_abi_struct_size"),
            status_string: symbol!(library, "transcribe_status_string"),
            init_backends: symbol!(library, "transcribe_init_backends"),
            init_backends_default: symbol!(library, "transcribe_init_backends_default"),
            device_count: symbol!(library, "transcribe_device_count"),
            model_load_params_init: symbol!(library, "transcribe_model_load_params_init"),
            model_load_file: symbol!(library, "transcribe_model_load_file"),
            model_free: symbol!(library, "transcribe_model_free"),
            model_backend: symbol!(library, "transcribe_model_backend"),
            model_supports: symbol!(library, "transcribe_model_supports"),
            session_params_init: symbol!(library, "transcribe_session_params_init"),
            session_init: symbol!(library, "transcribe_session_init"),
            session_free: symbol!(library, "transcribe_session_free"),
            run_params_init: symbol!(library, "transcribe_run_params_init"),
            run: symbol!(library, "transcribe_run"),
            full_text: symbol!(library, "transcribe_full_text"),
            detected_language: symbol!(library, "transcribe_detected_language"),
            stream_params_init: symbol!(library, "transcribe_stream_params_init"),
            stream_begin: symbol!(library, "transcribe_stream_begin"),
            stream_feed: symbol!(library, "transcribe_stream_feed"),
            stream_finalize: symbol!(library, "transcribe_stream_finalize"),
            stream_get_text: symbol!(library, "transcribe_stream_get_text"),
            stream_text_init: symbol!(library, "transcribe_stream_text_init"),
            stream_update_init: symbol!(library, "transcribe_stream_update_init"),
            stream_reset: symbol!(library, "transcribe_stream_reset"),
            _library: library,
        })
    }

    /// `verifyLayouts`' native-agreement check for the structs this engine fills.
    fn verify_layouts(&self) -> Result<(), String> {
        let mut mismatches = Vec::new();
        for (name, (id, size)) in [
            ("transcribe_model_load_params", MODEL_LOAD_PARAMS),
            ("transcribe_session_params", SESSION_PARAMS),
            ("transcribe_run_params", RUN_PARAMS),
            ("transcribe_stream_params", STREAM_PARAMS),
            ("transcribe_stream_update", STREAM_UPDATE),
            ("transcribe_stream_text", STREAM_TEXT),
        ] {
            // SAFETY: `transcribe_abi_struct_size` takes any id and returns 0 for unknown ones.
            let native = unsafe { (self.abi_struct_size)(id) };
            if native != size {
                mismatches.push(format!("{name}: size {size} != native {native}"));
            }
        }
        if mismatches.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "transcribe_cpp ABI layout check failed — this is a version/build skew between the binding and the native library:\n  {}",
                mismatches.join("\n  ")
            ))
        }
    }

    fn status_text(&self, status: Status) -> String {
        // SAFETY: `transcribe_status_string` returns a static string (or null) for any status.
        owned_text(unsafe { (self.status_string)(status) }).unwrap_or_else(|| "unknown status".to_owned())
    }

    /// `check`: the binding's `STATUS_TO_EXC` class for a failed status.
    fn check(&self, status: Status, context: &str) -> Result<(), TranscribeCppError> {
        if status == OK {
            return Ok(());
        }
        let message = format!("{context}: {} (status {status})", self.status_text(status));
        if status == ERR_ABORTED {
            return Err(TranscribeCppError::Aborted(message));
        }
        let name = match status {
            1 | 9 => "InvalidArgument",
            2 => "NotImplementedByModel",
            3 => "ModelFileNotFound",
            4..=6 => "ModelLoadError",
            7 => "OutOfMemory",
            8 => "BackendError",
            10..=12 | 15 | 16 => "UnsupportedRequest",
            14 => "AbiError",
            17 => "InputTooLong",
            18 => "OutputTruncated",
            19 => "OutputRepetition",
            20 => "UnsupportedRole",
            21 => "InputTooShort",
            _ => "TranscribeError",
        };
        Err(TranscribeCppError::Native { name: name.to_owned(), message })
    }
}

fn owned_text(ptr: *const c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the library returns NUL-terminated strings owned by the session or static storage,
    // valid until the next call on that session; they are copied out at once.
    Some(unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
}

/// An 8-byte-aligned, zeroed buffer for one `transcribe_*` params struct.
struct Params {
    words: Vec<u64>,
}

impl Params {
    fn new(size: usize, init: unsafe extern "C" fn(*mut u8)) -> Self {
        let mut params = Self { words: vec![0; size.div_ceil(8)] };
        // SAFETY: the buffer is the struct's verified native size, 8-byte aligned and zeroed;
        // `*_init` writes `struct_size` and the defaults into it.
        unsafe { init(params.as_mut_ptr()) };
        params
    }

    fn as_mut_ptr(&mut self) -> *mut u8 {
        self.words.as_mut_ptr().cast()
    }

    fn as_ptr(&self) -> *const u8 {
        self.words.as_ptr().cast()
    }

    fn bytes(&self) -> &[u8] {
        // SAFETY: a `[u64]` is always readable as bytes of the same total length.
        unsafe { std::slice::from_raw_parts(self.as_ptr(), self.words.len() * 8) }
    }

    fn put(&mut self, offset: usize, bytes: &[u8]) {
        let end = offset + bytes.len();
        // SAFETY: as in `bytes`, viewed mutably; the range is checked against the buffer below.
        let all = unsafe { std::slice::from_raw_parts_mut(self.as_mut_ptr(), self.words.len() * 8) };
        if let Some(slot) = all.get_mut(offset..end) {
            slot.copy_from_slice(bytes);
        }
    }

    fn put_i32(&mut self, offset: usize, value: i32) {
        self.put(offset, &value.to_ne_bytes());
    }

    fn put_ptr<T>(&mut self, offset: usize, value: *const T) {
        self.put(offset, &(value as usize).to_ne_bytes());
    }

    fn get_ptr(&self, offset: usize) -> *const c_char {
        const WIDTH: usize = std::mem::size_of::<usize>();
        let mut raw = [0u8; WIDTH];
        raw.copy_from_slice(&self.bytes()[offset..offset + WIDTH]);
        usize::from_ne_bytes(raw) as *const c_char
    }

    fn get_u64(&self, offset: usize) -> u64 {
        let mut raw = [0u8; 8];
        raw.copy_from_slice(&self.bytes()[offset..offset + 8]);
        u64::from_ne_bytes(raw)
    }
}

fn c_string(value: &str, what: &str) -> Result<CString, TranscribeCppError> {
    CString::new(value).map_err(|_| TranscribeCppError::Native {
        name: "InvalidArgument".to_owned(),
        message: format!("{what} must not contain NUL"),
    })
}

/// A run params struct and the C strings it points at, kept alive for the call.
struct RunParams {
    params: Params,
    _strings: Vec<CString>,
    _vocabulary: Vec<*const c_char>,
}

fn run_params(
    api: &Api,
    timestamps: i32,
    language: Option<&str>,
    vocabulary: Option<&[String]>,
    prompt: Option<&str>,
    spec_k_drafts: Option<i32>,
) -> Result<RunParams, TranscribeCppError> {
    let mut params = Params::new(RUN_PARAMS.1, api.run_params_init);
    let mut strings = Vec::new();
    params.put_i32(8, 0); // task: transcribe
    params.put_i32(12, timestamps);
    if let Some(language) = language {
        let language = c_string(language, "language")?;
        params.put_ptr(32, language.as_ptr());
        strings.push(language);
    }
    if let Some(k) = spec_k_drafts {
        params.put_i32(64, k);
    }
    let mut pointers = Vec::new();
    if let Some(words) = vocabulary.filter(|w| !w.is_empty()) {
        for word in words {
            let word = c_string(word, "vocabulary")?;
            pointers.push(word.as_ptr());
            strings.push(word);
        }
        params.put_ptr(72, pointers.as_ptr());
        params.put_i32(80, i32::try_from(pointers.len()).unwrap_or(i32::MAX));
    }
    if let Some(prompt) = prompt {
        let prompt = c_string(prompt, "prompt")?;
        params.put_ptr(88, prompt.as_ptr());
        strings.push(prompt);
    }
    Ok(RunParams { params, _strings: strings, _vocabulary: pointers })
}

/// The `transcribe-cpp` module (`TranscribeCppModule`): the library at `path`.
pub struct NativeTranscribeCpp {
    path: PathBuf,
    api: Option<Arc<Api>>,
}

impl NativeTranscribeCpp {
    /// The module for the library at `path` (nothing loads until `initialize`).
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self { path, api: None }
    }
}

impl TranscribeCppModule for NativeTranscribeCpp {
    fn initialize(&mut self) -> Result<(), String> {
        if self.api.is_some() {
            return Ok(());
        }
        let api = Api::load(&self.path)?;
        api.verify_layouts()?;
        // ggml loads its backends (Metal, the CPU variants) from the library's own directory.
        let dir = self.path.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
        let dir = CString::new(dir).map_err(|e| e.to_string())?;
        // SAFETY: a NUL-terminated directory path; init is idempotent.
        let mut status = unsafe { (api.init_backends)(dir.as_ptr()) };
        if status != OK {
            // SAFETY: no arguments.
            status = unsafe { (api.init_backends_default)() };
        }
        // SAFETY: no arguments; valid after init.
        if status == OK && unsafe { (api.device_count)() } <= 0 {
            status = 8;
        }
        if status != OK {
            return Err(format!(
                "transcribe_init_backends found no usable compute device in {}: {} (status {status})",
                self.path.parent().map(|d| d.display().to_string()).unwrap_or_default(),
                api.status_text(status)
            ));
        }
        self.api = Some(Arc::new(api));
        Ok(())
    }

    fn load_model(
        &mut self,
        file_path: &str,
        backend: &str,
    ) -> Result<Box<dyn TranscribeModelHandle>, TranscribeCppError> {
        let Some(api) = self.api.clone() else {
            return Err(TranscribeCppError::EngineUnavailable("transcribe.cpp is not initialized".to_owned()));
        };
        let mut params = Params::new(MODEL_LOAD_PARAMS.1, api.model_load_params_init);
        params.put_i32(8, if backend == "cpu" { BACKEND_CPU } else { BACKEND_AUTO });
        let path = c_string(file_path, "model path")?;
        let mut handle: Handle = std::ptr::null_mut();
        // SAFETY: a NUL-terminated path, an initialised params struct of the verified size and a
        // valid out-pointer.
        let status = unsafe { (api.model_load_file)(path.as_ptr(), params.as_ptr(), &raw mut handle) };
        api.check(status, &format!("loading model {file_path}"))?;
        if handle.is_null() {
            return Err(TranscribeCppError::Native {
                name: "ModelLoadError".to_owned(),
                message: format!("model load returned a null handle for {file_path}"),
            });
        }
        // SAFETY: a live model handle.
        let backend = owned_text(unsafe { (api.model_backend)(handle) }).unwrap_or_default();
        Ok(Box::new(NativeModel { api, handle, backend }))
    }
}

struct NativeModel {
    api: Arc<Api>,
    handle: Handle,
    backend: String,
}

// SAFETY: transcribe.cpp handles are not tied to the thread that made them; the worker drives
// one engine from one thread at a time (`&mut self` everywhere).
unsafe impl Send for NativeModel {}

impl TranscribeModelHandle for NativeModel {
    fn backend(&self) -> &str {
        &self.backend
    }

    fn supports(&self, feature: &str) -> bool {
        let feature = match feature {
            "vocabulary" => FEATURE_VOCABULARY,
            "context_prompt" => FEATURE_CONTEXT_PROMPT,
            _ => return false,
        };
        if self.handle.is_null() {
            return false;
        }
        // SAFETY: a live model handle and a feature id from the header.
        unsafe { (self.api.model_supports)(self.handle, feature) }
    }

    fn create_session(&mut self) -> Box<dyn TranscribeSessionHandle> {
        let params = Params::new(SESSION_PARAMS.1, self.api.session_params_init);
        let mut handle: Handle = std::ptr::null_mut();
        let status = if self.handle.is_null() {
            3
        } else {
            // SAFETY: a live model handle, initialised params and a valid out-pointer.
            unsafe { (self.api.session_init)(self.handle, params.as_ptr(), &raw mut handle) }
        };
        let error = self.api.check(status, "opening session").err();
        Box::new(NativeSession { api: Arc::clone(&self.api), handle, error })
    }

    fn dispose(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: the handle is live and freed exactly once (nulled below).
            unsafe { (self.api.model_free)(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

impl Drop for NativeModel {
    fn drop(&mut self) {
        self.dispose();
    }
}

struct NativeSession {
    api: Arc<Api>,
    handle: Handle,
    error: Option<TranscribeCppError>,
}

// SAFETY: as for `NativeModel`.
unsafe impl Send for NativeSession {}

impl NativeSession {
    fn live(&self) -> Result<Handle, TranscribeCppError> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        if self.handle.is_null() {
            return Err(TranscribeCppError::Native {
                name: "TranscribeError".to_owned(),
                message: "session has been disposed".to_owned(),
            });
        }
        Ok(self.handle)
    }
}

impl TranscribeSessionHandle for NativeSession {
    fn run(
        &mut self,
        samples: &[f32],
        options: &TranscribeRunOptions,
    ) -> Result<TranscribeRunOutput, TranscribeCppError> {
        let handle = self.live()?;
        let timestamps = if options.timestamps == "none" { TIMESTAMPS_NONE } else { TIMESTAMPS_AUTO };
        let params = run_params(
            &self.api,
            timestamps,
            options.language.as_deref(),
            options.vocabulary.as_deref(),
            options.prompt.as_deref(),
            None,
        )?;
        let count = c_int::try_from(samples.len()).map_err(|_| TranscribeCppError::Native {
            name: "InputTooLong".to_owned(),
            message: "transcribe_run: input too long".to_owned(),
        })?;
        // SAFETY: a live session, `count` readable f32 samples and a run params struct whose
        // strings outlive the call.
        let status = unsafe { (self.api.run)(handle, samples.as_ptr(), count, params.params.as_ptr()) };
        self.api.check(status, "transcribe_run")?;
        // SAFETY: a live session after a successful run.
        let text = owned_text(unsafe { (self.api.full_text)(handle) }).unwrap_or_default();
        // SAFETY: as above.
        let language = owned_text(unsafe { (self.api.detected_language)(handle) }).filter(|l| !l.is_empty());
        Ok(TranscribeRunOutput { text, language })
    }

    fn stream(
        &mut self,
        options: &TranscribeStreamOptions,
    ) -> Result<Box<dyn TranscribeStreamHandle>, TranscribeCppError> {
        let handle = self.live()?;
        let run = run_params(
            &self.api,
            TIMESTAMPS_AUTO,
            options.language.as_deref(),
            options.vocabulary.as_deref(),
            options.prompt.as_deref(),
            Some(-1),
        )?;
        let mut stream = Params::new(STREAM_PARAMS.1, self.api.stream_params_init);
        stream.put_i32(16, STREAM_COMMIT_AUTO);
        // SAFETY: a live session and both params structs; begin copies what it keeps.
        let status = unsafe { (self.api.stream_begin)(handle, run.params.as_ptr(), stream.as_ptr()) };
        self.api.check(status, "transcribe_stream_begin")?;
        Ok(Box::new(NativeStream { api: Arc::clone(&self.api), session: handle }))
    }

    fn dispose(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: the handle is live and freed exactly once (nulled below).
            unsafe { (self.api.session_free)(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

impl Drop for NativeSession {
    fn drop(&mut self) {
        self.dispose();
    }
}

/// A stream on its session. The engine resets or finalizes it before the session is disposed.
struct NativeStream {
    api: Arc<Api>,
    session: Handle,
}

// SAFETY: as for `NativeModel`.
unsafe impl Send for NativeStream {}

impl NativeStream {
    /// `Stream.text`: `{ full, committed, tentative }`.
    fn text(&self) -> Result<(String, String, String), TranscribeCppError> {
        let mut text = Params::new(STREAM_TEXT.1, self.api.stream_text_init);
        // SAFETY: a live session and a stream text struct of the verified size.
        let status = unsafe { (self.api.stream_get_text)(self.session, text.as_mut_ptr()) };
        self.api.check(status, "transcribe_stream_get_text")?;
        let field = |ptr_at: usize, len_at: usize| {
            let ptr = text.get_ptr(ptr_at);
            let len = usize::try_from(text.get_u64(len_at)).unwrap_or(0);
            if ptr.is_null() || len == 0 {
                return String::new();
            }
            // SAFETY: the library reports `len` readable bytes at `ptr`, owned by the session
            // until the next stream call; they are copied out at once.
            String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), len) }).into_owned()
        };
        Ok((field(8, 16), field(24, 32), field(40, 48)))
    }
}

impl TranscribeStreamHandle for NativeStream {
    fn feed(&mut self, samples: &[f32]) -> Result<StreamFeedText, TranscribeCppError> {
        let mut update = Params::new(STREAM_UPDATE.1, self.api.stream_update_init);
        let count = c_int::try_from(samples.len()).unwrap_or(c_int::MAX);
        // SAFETY: a live session with an active stream, `count` readable samples and an update
        // struct of the verified size.
        let status = unsafe { (self.api.stream_feed)(self.session, samples.as_ptr(), count, update.as_mut_ptr()) };
        self.api.check(status, "transcribe_stream_feed")?;
        let (_, committed, tentative) = self.text()?;
        Ok(StreamFeedText { committed: committed.trim().to_owned(), tentative: tentative.trim().to_owned() })
    }

    fn finalize(&mut self) -> Result<TranscribeRunOutput, TranscribeCppError> {
        let mut update = Params::new(STREAM_UPDATE.1, self.api.stream_update_init);
        // SAFETY: a live session with an active stream and an update struct of the verified size.
        let status = unsafe { (self.api.stream_finalize)(self.session, update.as_mut_ptr()) };
        self.api.check(status, "transcribe_stream_finalize")?;
        let (full, _, _) = self.text()?;
        // SAFETY: a live session.
        let language = owned_text(unsafe { (self.api.detected_language)(self.session) }).filter(|l| !l.is_empty());
        Ok(TranscribeRunOutput { text: full, language })
    }

    fn reset(&mut self) {
        // SAFETY: a live session; resetting an idle or finished stream is a no-op.
        unsafe { (self.api.stream_reset)(self.session) };
    }
}

/// Run one decode directly (no worker), for checking a library and a model by hand.
///
/// # Errors
/// The engine's failure.
pub fn probe_run(library: &Path, model: &Path, samples: &[f32]) -> Result<TranscribeRunOutput, String> {
    let mut module = NativeTranscribeCpp::new(library.to_path_buf());
    module.initialize()?;
    let mut model = module.load_model(&model.to_string_lossy(), "auto").map_err(|e| e.to_string())?;
    let mut session = model.create_session();
    let options =
        TranscribeRunOptions { timestamps: "none".to_owned(), language: None, vocabulary: None, prompt: None };
    let out = session.run(samples, &options).map_err(|e| e.to_string());
    session.dispose();
    model.dispose();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_library_that_will_not_load_is_reported_with_the_reason() {
        let mut module = NativeTranscribeCpp::new(PathBuf::from("/nonexistent/libtranscribe.dylib"));
        let error = module.initialize().unwrap_err();
        assert!(error.contains("libtranscribe"), "{error}");
    }

    #[test]
    fn params_buffers_place_fields_at_the_captured_offsets() {
        unsafe extern "C" fn noop(_: *mut u8) {}
        let mut params = Params::new(RUN_PARAMS.1, noop);
        params.put_i32(12, TIMESTAMPS_NONE);
        params.put_i32(80, 2);
        assert_eq!(params.bytes().len(), 104);
        assert_eq!(&params.bytes()[80..84], &2i32.to_ne_bytes());
        // Writes past the struct are dropped, never out of bounds.
        params.put_i32(104, 7);
        assert_eq!(params.bytes().len(), 104);
    }
}
