// C ABI of the Swift bridge in swift/FoundationModelsFFI.swift.
//
// Every declaration here mirrors a `@_cdecl` function of the bridge, and the
// constants mirror its status codes and availability values. Change both sides
// together.

use std::os::raw::{c_char, c_void};

/// Status codes the bridge reports (Swift `StatusCode`).
pub mod status {
    pub const OK: i32 = 0;
    pub const CANCELLED: i32 = 1;
    pub const EXCEEDED_CONTEXT_WINDOW_SIZE: i32 = 2;
    pub const GUARDRAIL_VIOLATION: i32 = 3;
    pub const REFUSAL: i32 = 4;
    pub const RATE_LIMITED: i32 = 5;
    pub const CONCURRENT_REQUESTS: i32 = 6;
    pub const ASSETS_UNAVAILABLE: i32 = 7;
    pub const UNSUPPORTED_LANGUAGE_OR_LOCALE: i32 = 8;
    pub const UNSUPPORTED_GUIDE: i32 = 9;
    pub const DECODING_FAILURE: i32 = 10;
    pub const TIMEOUT: i32 = 11;
    pub const UNSUPPORTED_CAPABILITY: i32 = 12;
    pub const UNSUPPORTED_TRANSCRIPT_CONTENT: i32 = 13;
    pub const TRANSCRIPT_MUTATION_WHILE_RESPONDING: i32 = 14;
    pub const INVALID_SCHEMA: i32 = 15;
    pub const INVALID_INPUT: i32 = 16;
    pub const UNSUPPORTED_OS: i32 = 17;
}

/// Values of `fm_availability`.
pub mod availability {
    pub const AVAILABLE: i32 = 0;
    pub const APPLE_INTELLIGENCE_NOT_ENABLED: i32 = 1;
    pub const DEVICE_NOT_ELIGIBLE: i32 = 2;
    pub const MODEL_NOT_READY: i32 = 3;
}

/// Values of the `guardrails` arguments.
pub mod guardrails {
    pub const DEFAULT: i32 = 0;
    pub const PERMISSIVE_CONTENT_TRANSFORMATIONS: i32 = 1;
}

/// Values of the `sampling_mode` arguments.
pub mod sampling {
    pub const SYSTEM: i32 = 0;
    pub const GREEDY: i32 = 1;
    pub const TOP_K: i32 = 2;
    pub const PROBABILITY_THRESHOLD: i32 = 3;
}

/// Values of `fm_token_count`'s `kind`.
pub mod token_count_kind {
    pub const PROMPT: i32 = 0;
    pub const INSTRUCTIONS: i32 = 1;
}

/// Values of `fm_session_create_from_entries`' roles.
pub mod role {
    pub const PROMPT: i32 = 0;
    pub const RESPONSE: i32 = 1;
}

/// Text that extends the earlier chunks, or with `replace` the whole text so
/// far: `(user_data, bytes, len, replace)`.
pub type ChunkCallback = extern "C" fn(*mut c_void, *const u8, usize, bool);

/// The request's success, its last callback:
/// `(user_data, bytes, len, input_tokens, output_tokens)`, a count of -1 when
/// unknown.
pub type DoneCallback = extern "C" fn(*mut c_void, *const u8, usize, i64, i64);

/// The request's failure, its last callback:
/// `(user_data, status, message, message_len, context_size, token_count)`,
/// a size of -1 when unknown.
pub type ErrorCallback = extern "C" fn(*mut c_void, i32, *const u8, usize, i64, i64);

/// A token count's result: `(user_data, count, status, message, message_len)`.
pub type CountCallback = extern "C" fn(*mut c_void, i64, i32, *const u8, usize);

// Linking is configured by build.rs.
unsafe extern "C" {
    /// The on-device model's availability, one of the `availability` values
    /// or any other value for an unavailability without a known reason.
    pub fn fm_availability() -> i32;

    /// The on-device model's context window in tokens, or -1 when the bridge
    /// was built with an SDK before 26.4.
    pub fn fm_context_size() -> i64;

    /// Whether the bridge's SDK, the OS, and the on-device model take images.
    pub fn fm_supports_images() -> bool;

    /// Counts the tokens of `text` (a `token_count_kind`), and reports once
    /// through `on_count`, possibly on another thread.
    pub fn fm_token_count(
        kind: i32,
        text: *const c_char,
        user_data: *mut c_void,
        on_count: CountCallback,
    );

    /// A new request handle, owned by the caller until `fm_request_release`.
    pub fn fm_request_create() -> *mut c_void;

    /// Decodes an encoded image, copying its bytes, and adds it to the prompt
    /// of a request that has not started, after the images added before it.
    /// Returns a `status`, with a description of a failure in `out_message`
    /// that the caller frees with `fm_free_string`.
    pub fn fm_request_add_image(
        request: *mut c_void,
        bytes: *const u8,
        len: usize,
        out_message: *mut *mut c_char,
    ) -> i32;

    /// Cancels a request. A request cancelled before it starts never starts.
    pub fn fm_request_cancel(request: *mut c_void);

    /// Releases the caller's reference to a request.
    pub fn fm_request_release(request: *mut c_void);

    /// A session with optional instructions, or NULL.
    pub fn fm_session_create(instructions: *const c_char, guardrails: i32) -> *mut c_void;

    /// A session from transcript JSON, or NULL with a description in
    /// `out_message` that the caller frees with `fm_free_string`.
    pub fn fm_session_create_from_transcript_json(
        transcript_json: *const c_char,
        guardrails: i32,
        out_message: *mut *mut c_char,
    ) -> *mut c_void;

    /// A session from optional instructions and `count` history entries, or
    /// NULL for an invalid role or a NULL text.
    pub fn fm_session_create_from_entries(
        instructions: *const c_char,
        roles: *const i32,
        texts: *const *const c_char,
        count: isize,
        guardrails: i32,
    ) -> *mut c_void;

    /// Releases a session.
    pub fn fm_session_release(session: *mut c_void);

    /// The session's transcript JSON, or NULL with a description in
    /// `out_message`. The caller frees both with `fm_free_string`.
    pub fn fm_session_transcript_json(
        session: *mut c_void,
        out_message: *mut *mut c_char,
    ) -> *mut c_char;

    /// Frees a string the bridge returned. NULL is a no-op.
    pub fn fm_free_string(ptr: *mut c_char);

    /// Starts a complete response. Reports through `on_done` or `on_error`,
    /// exactly once, possibly on another thread.
    pub fn fm_session_respond(
        session: *mut c_void,
        request: *mut c_void,
        prompt: *const c_char,
        sampling_mode: i32,
        top_k: isize,
        probability_threshold: f64,
        has_seed: bool,
        seed: u64,
        has_temperature: bool,
        temperature: f64,
        maximum_response_tokens: isize,
        json_schema: *const c_char,
        include_schema_in_prompt: bool,
        user_data: *mut c_void,
        on_done: DoneCallback,
        on_error: ErrorCallback,
    );

    /// Starts a streamed response. Reports chunks through `on_chunk`, then
    /// exactly one of `on_done` or `on_error`, possibly on another thread.
    pub fn fm_session_stream(
        session: *mut c_void,
        request: *mut c_void,
        prompt: *const c_char,
        sampling_mode: i32,
        top_k: isize,
        probability_threshold: f64,
        has_seed: bool,
        seed: u64,
        has_temperature: bool,
        temperature: f64,
        maximum_response_tokens: isize,
        user_data: *mut c_void,
        on_chunk: ChunkCallback,
        on_done: DoneCallback,
        on_error: ErrorCallback,
    );
}
