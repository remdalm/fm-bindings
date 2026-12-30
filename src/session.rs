// Language Model Session - the main API for Foundation Models

use crate::call::{
    CallContext, CancellationToken, Outcome, RequestHandle, SessionGate, StreamEvent,
    chunk_trampoline, done_trampoline, error_from_status, error_trampoline,
};
use crate::error::{Error, ErrorKind, Result};
use crate::ffi;
use crate::image::Image;
use crate::model;
use crate::options::{GenerationOptions, Guardrails};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::ptr::{self, NonNull};
use std::time::Duration;

/// How long a request waits for the session's previous request to end.
const CONCURRENT_REQUEST_WAIT: Duration = Duration::from_secs(2);

/// The deepest nesting of JSON objects and arrays a schema may have. The
/// framework decodes a schema recursively on a small Swift concurrency stack,
/// and a deep enough schema overflows it, which kills the process.
const MAX_SCHEMA_DEPTH: usize = 64;

/// One earlier turn of a conversation, for [`SessionConfig::history`].
///
/// A later version may add other kinds of turns, so a `match` on an entry
/// needs a wildcard arm.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HistoryEntry {
    /// A prompt the user sent.
    Prompt(String),
    /// A response the model gave.
    Response(String),
}

/// How to create a [`LanguageModelSession`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionConfig {
    /// Instructions that guide the model for the whole session, the first
    /// entry of its transcript.
    pub instructions: Option<String>,
    /// Earlier turns, oldest first, that the session continues from.
    pub history: Vec<HistoryEntry>,
    /// The guardrails the session applies.
    pub guardrails: Guardrails,
}

/// A request's result. A later version may add fields.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Response {
    /// The response's text, or for a request with a JSON schema the generated
    /// content as JSON.
    pub text: String,
    /// The tokens the request used, reported on a 27 OS by a bridge built
    /// with SDK 27 or later, and never for a streamed request.
    pub usage: Option<Usage>,
}

/// The tokens one request used. A later version may add other counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Usage {
    /// Input tokens: instructions, history, prompt, and schema.
    pub input_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
}

/// A session for interacting with Apple's Foundation Models
///
/// This provides access to the on-device language model through the
/// FoundationModels framework. Every session uses the on-device
/// `SystemLanguageModel`: the bindings never use Private Cloud Compute or
/// another model. Requires macOS 26+ or iOS 26+ with Apple Intelligence
/// enabled.
///
/// # Session State
///
/// Each session keeps a transcript of its instructions, prompts, and
/// responses. The transcript can be serialized to JSON for persistence and used
/// to restore sessions across app launches.
///
/// # Creating Sessions
///
/// - [`LanguageModelSession::new()`] - Create without instructions
/// - [`LanguageModelSession::with_instructions()`] - Create with system prompt
/// - [`LanguageModelSession::with_config()`] - Create with instructions,
///   earlier turns, and guardrails
/// - [`LanguageModelSession::from_transcript_json()`] - Restore from saved transcript
///
/// # Getting Responses
///
/// - [`response()`](Self::response) - Blocking response (waits for completion)
/// - [`stream_response()`](Self::stream_response) - Streaming response
/// - [`request()`](Self::request) - A request with images, generation options, a
///   JSON schema, or a [`CancellationToken`]
///
/// Every request blocks the calling thread until it ends. A session answers
/// one request at a time. A request made while another one runs on the same
/// session waits up to two seconds for it to return, and fails with
/// [`ErrorKind::ConcurrentRequests`] if it does not. A request also waits up
/// to two seconds for the framework to finish stopping an earlier request,
/// which matters right after a cancelled one (or one whose streaming callback
/// panicked), and fails the same way if the framework is still responding.
/// A request whose token is cancelled while it waits stops waiting and fails
/// with [`ErrorKind::Cancelled`]. A request started from a streaming callback
/// of the same session always fails after the first wait, because the request
/// it waits for cannot return until the callback does.
pub struct LanguageModelSession {
    ptr: NonNull<std::ffi::c_void>,
    gate: SessionGate,
}

// Safety: the Swift LanguageModelSession is thread-safe, and the session's
// gate runs one request at a time on it.
unsafe impl Send for LanguageModelSession {}
unsafe impl Sync for LanguageModelSession {}

impl LanguageModelSession {
    /// Creates a new language model session without instructions
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Unavailable`] if the on-device model is unavailable.
    pub fn new() -> Result<Self> {
        Self::with_config(&SessionConfig::default())
    }

    /// Creates a new language model session with instructions
    ///
    /// Instructions define the model's persona, behavior, and guidelines for the
    /// entire session. They are always the first entry in the session transcript.
    ///
    /// # Errors
    ///
    /// * [`ErrorKind::Unavailable`] - If the on-device model is unavailable
    /// * [`ErrorKind::InvalidInput`] - If the instructions contain a NUL byte
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use fm_bindings::LanguageModelSession;
    /// let session = LanguageModelSession::with_instructions(
    ///     "You are a helpful coding assistant. Provide concise answers."
    /// )?;
    /// # Ok::<(), fm_bindings::Error>(())
    /// ```
    pub fn with_instructions(instructions: &str) -> Result<Self> {
        Self::with_config(&SessionConfig {
            instructions: Some(instructions.to_owned()),
            ..SessionConfig::default()
        })
    }

    /// Creates a session from instructions, earlier turns, and guardrails.
    ///
    /// The history becomes the session's transcript after the instructions,
    /// so the next request continues the conversation.
    ///
    /// # Errors
    ///
    /// * [`ErrorKind::Unavailable`] - If the on-device model is unavailable
    /// * [`ErrorKind::InvalidInput`] - If any text contains a NUL byte
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use fm_bindings::{Guardrails, HistoryEntry, LanguageModelSession, SessionConfig};
    ///
    /// let session = LanguageModelSession::with_config(&SessionConfig {
    ///     instructions: Some("You are a helpful assistant.".into()),
    ///     history: vec![
    ///         HistoryEntry::Prompt("My name is Alice.".into()),
    ///         HistoryEntry::Response("Nice to meet you, Alice!".into()),
    ///     ],
    ///     guardrails: Guardrails::Default,
    /// })?;
    /// let answer = session.response("What is my name?")?;
    /// # Ok::<(), fm_bindings::Error>(())
    /// ```
    pub fn with_config(config: &SessionConfig) -> Result<Self> {
        model::ensure_available()?;
        let instructions = config
            .instructions
            .as_deref()
            .map(|text| c_string(text, "the instructions"))
            .transpose()?;
        let instructions_ptr = instructions.as_ref().map_or(ptr::null(), |s| s.as_ptr());
        let guardrails = config.guardrails.to_raw();

        let ptr = if config.history.is_empty() {
            // SAFETY: `instructions_ptr` is NULL or a C string alive for the call.
            unsafe { ffi::fm_session_create(instructions_ptr, guardrails) }
        } else {
            let mut roles = Vec::with_capacity(config.history.len());
            let mut texts = Vec::with_capacity(config.history.len());
            for entry in &config.history {
                let (role, text) = match entry {
                    HistoryEntry::Prompt(text) => (ffi::role::PROMPT, text),
                    HistoryEntry::Response(text) => (ffi::role::RESPONSE, text),
                };
                roles.push(role);
                texts.push(c_string(text, "a history entry")?);
            }
            let text_ptrs: Vec<*const c_char> = texts.iter().map(|text| text.as_ptr()).collect();
            let count = isize::try_from(roles.len())
                .map_err(|_| Error::invalid_input("the history is too long"))?;
            // SAFETY: the arrays hold `count` roles and C strings, alive for the call.
            unsafe {
                ffi::fm_session_create_from_entries(
                    instructions_ptr,
                    roles.as_ptr(),
                    text_ptrs.as_ptr(),
                    count,
                    guardrails,
                )
            }
        };
        Self::from_raw(ptr)
    }

    /// Creates a session from a serialized transcript JSON
    ///
    /// This restores a previous session state, including the original instructions
    /// and full conversation history. Use this to resume conversations across
    /// app launches. A transcript with images needs macOS 27 or iOS 27.
    ///
    /// # Errors
    ///
    /// * [`ErrorKind::Unavailable`] - If the on-device model is unavailable
    /// * [`ErrorKind::InvalidTranscript`] - If the JSON does not decode as a
    ///   transcript; [`Error::detail`] holds the decoder's description
    /// * [`ErrorKind::InvalidInput`] - If the JSON contains a NUL byte
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use fm_bindings::LanguageModelSession;
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let json = std::fs::read_to_string("session.json")?;
    /// let session = LanguageModelSession::from_transcript_json(&json)?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn from_transcript_json(transcript_json: &str) -> Result<Self> {
        Self::from_transcript_json_with_guardrails(transcript_json, Guardrails::Default)
    }

    /// Creates a session from a serialized transcript JSON with the given
    /// guardrails. See [`from_transcript_json`](Self::from_transcript_json).
    pub fn from_transcript_json_with_guardrails(
        transcript_json: &str,
        guardrails: Guardrails,
    ) -> Result<Self> {
        model::ensure_available()?;
        let json = c_string(transcript_json, "the transcript JSON")?;
        let mut message: *mut c_char = ptr::null_mut();
        // SAFETY: `json` is a C string alive for the call, and `message`
        // receives a string the bridge allocated, or stays NULL.
        let ptr = unsafe {
            ffi::fm_session_create_from_transcript_json(
                json.as_ptr(),
                guardrails.to_raw(),
                &mut message,
            )
        };
        // SAFETY: `message` is NULL or a string the bridge allocated.
        let message = unsafe { take_bridge_string(message) };
        if ptr.is_null() {
            return Err(Error::with_detail(
                ErrorKind::InvalidTranscript,
                message.unwrap_or_default(),
            ));
        }
        Self::from_raw(ptr)
    }

    fn from_raw(ptr: *mut std::ffi::c_void) -> Result<Self> {
        NonNull::new(ptr)
            .map(|ptr| Self {
                ptr,
                gate: SessionGate::default(),
            })
            .ok_or_else(|| {
                Error::with_detail(ErrorKind::Internal, "the bridge returned no session")
            })
    }

    /// Returns the session transcript as JSON
    ///
    /// The transcript holds the instructions, prompts, and responses, and
    /// restores the session with [`from_transcript_json`](Self::from_transcript_json).
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Internal`] if the transcript does not encode.
    pub fn transcript_json(&self) -> Result<String> {
        let mut message: *mut c_char = ptr::null_mut();
        // SAFETY: the session is alive, and `message` receives a string the
        // bridge allocated, or stays NULL.
        let json = unsafe { ffi::fm_session_transcript_json(self.ptr.as_ptr(), &mut message) };
        // SAFETY: both are NULL or strings the bridge allocated.
        let (json, message) = unsafe { (take_bridge_string(json), take_bridge_string(message)) };
        json.ok_or_else(|| Error::with_detail(ErrorKind::Internal, message.unwrap_or_default()))
    }

    /// Generates a complete response with the system's default options.
    ///
    /// The session's transcript gains the prompt and the response.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::InvalidInput`] if the prompt is empty or contains a NUL
    /// byte, and any error of the framework.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use fm_bindings::LanguageModelSession;
    /// let session = LanguageModelSession::new()?;
    /// let response = session.response("What is the capital of France?")?;
    /// println!("{response}");
    /// # Ok::<(), fm_bindings::Error>(())
    /// ```
    pub fn response(&self, prompt: &str) -> Result<String> {
        self.request(prompt).respond().map(|response| response.text)
    }

    /// Streams a response with the system's default options, and returns its
    /// whole text.
    ///
    /// `on_event` runs on a thread of the framework while this call blocks;
    /// the events add up to the returned text. Keep it short: it holds up the
    /// stream. If it panics, the request is cancelled and the panic resumes on
    /// the calling thread.
    ///
    /// # Errors
    ///
    /// As [`response`](Self::response).
    ///
    /// # Examples
    ///
    /// ```no_run
    /// # use fm_bindings::LanguageModelSession;
    /// let session = LanguageModelSession::new()?;
    /// let mut shown = String::new();
    /// session.stream_response("Tell me a story", |event| {
    ///     event.apply_to(&mut shown);
    /// })?;
    /// # Ok::<(), fm_bindings::Error>(())
    /// ```
    pub fn stream_response<F>(&self, prompt: &str, on_event: F) -> Result<String>
    where
        F: FnMut(StreamEvent<'_>) + Send,
    {
        self.request(prompt)
            .stream(on_event)
            .map(|response| response.text)
    }

    /// Starts building a request for `prompt`.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use fm_bindings::{CancellationToken, GenerationOptions, LanguageModelSession};
    ///
    /// let session = LanguageModelSession::new()?;
    /// let cancel = CancellationToken::new();
    /// let verdict = session
    ///     .request("Is this reply polite? Answer with JSON.")
    ///     .options(GenerationOptions::greedy())
    ///     .json_schema(r#"{"title":"Verdict","type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false,"x-order":["ok"]}"#)
    ///     .cancellation(&cancel)
    ///     .respond()?;
    /// println!("{}", verdict.text);
    /// # Ok::<(), fm_bindings::Error>(())
    /// ```
    pub fn request<'a>(&'a self, prompt: &'a str) -> Request<'a> {
        Request {
            session: self,
            prompt,
            images: &[],
            options: GenerationOptions::default(),
            json_schema: None,
            include_schema_in_prompt: true,
            cancellation: None,
        }
    }
}

impl Drop for LanguageModelSession {
    fn drop(&mut self) {
        // SAFETY: the session holds the bridge's retained reference, and no
        // request can run while it drops.
        unsafe { ffi::fm_session_release(self.ptr.as_ptr()) }
    }
}

/// A request being built by [`LanguageModelSession::request`].
#[derive(Debug, Clone, Copy)]
#[must_use = "a request does nothing until `respond` or `stream`"]
pub struct Request<'a> {
    session: &'a LanguageModelSession,
    prompt: &'a str,
    images: &'a [Image<'a>],
    options: GenerationOptions,
    json_schema: Option<&'a str>,
    include_schema_in_prompt: bool,
    cancellation: Option<&'a CancellationToken>,
}

impl std::fmt::Debug for LanguageModelSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LanguageModelSession")
            .finish_non_exhaustive()
    }
}

impl<'a> Request<'a> {
    /// Sends `images` with the prompt, after its text and in this order, in
    /// place of any set before. The prompt must still have text.
    ///
    /// Needs macOS 27 or iOS 27 and a build with SDK 27 or later: see
    /// [`supports_images`](crate::supports_images). An image takes up to a few
    /// hundred tokens of the context window. The model describes scenes and
    /// reads large text; it is unreliable for small or dense text, which reads
    /// better cropped into several images.
    ///
    /// The images are decoded on the calling thread before the request starts,
    /// and before it waits for an earlier request on the session. A cancel
    /// waits for the image being decoded.
    ///
    /// They stay in the session's transcript, so later requests can refer to
    /// them, and [`transcript_json`](LanguageModelSession::transcript_json)
    /// contains the pictures themselves.
    ///
    /// On macOS 27, a request with images now and then fails inside the
    /// framework: the error is [`ErrorKind::Unknown`], with
    /// `ModelManagerError Code=1001` in its [`Error::detail`]. Be ready to send
    /// the request again after a pause, more than once if needed. It happens
    /// more often while other sessions answer text requests, which can also make
    /// the request take many times longer.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use fm_bindings::{Image, LanguageModelSession};
    ///
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// let photo = std::fs::read("fridge.jpg")?;
    /// let response = LanguageModelSession::new()?
    ///     .request("List all food items in this photo.")
    ///     .images(&[Image::new(&photo)])
    ///     .respond()?;
    /// println!("{}", response.text);
    /// # Ok(())
    /// # }
    /// ```
    pub fn images(mut self, images: &'a [Image<'a>]) -> Self {
        self.images = images;
        self
    }

    /// Sets the generation options.
    pub fn options(mut self, options: GenerationOptions) -> Self {
        self.options = options;
        self
    }

    /// Constrains the output to a JSON schema. The response's text is then the
    /// generated content as JSON, with its keys in no particular order: the
    /// order is not the one the model generated them in, and can change from
    /// one run of the program to the next, even with greedy sampling. Parse
    /// the text rather than compare it as a string.
    ///
    /// The schema is the JSON form of the framework's `GenerationSchema`, what
    /// `JSONEncoder` writes for a `@Generable` type, which is stricter than
    /// JSON Schema:
    ///
    /// - Every object node, nested ones included, needs `title`,
    ///   `"type": "object"`, `properties`, `required` (even when empty),
    ///   `"additionalProperties": false`, and `"x-order"`: the names of all its
    ///   properties, optional ones included, in the order the model generates
    ///   them.
    /// - The framework tells object types apart by their titles, so give each
    ///   distinct object its own title: object nodes that share a title may
    ///   take one shape.
    /// - `JSONEncoder` puts a nested type in `"$defs"` and refers to it with
    ///   `{"$ref": "#/$defs/Name"}`; a definition's title is its key.
    ///
    /// Without these the framework may refuse the schema with
    /// [`ErrorKind::InvalidSchema`], or generate the wrong shape. The schema may
    /// nest JSON objects and arrays at most 64 levels deep, each object node and
    /// its `properties` map counting as one level each, so about 30 object
    /// nodes can nest. A deeper schema is refused with
    /// [`ErrorKind::InvalidSchema`] before it reaches the framework, whose
    /// decoder would overflow its stack.
    ///
    /// ```text
    /// {"title": "Verdict", "type": "object",
    ///  "properties": {"ok": {"type": "boolean"}, "reason": {"type": "string"}},
    ///  "required": ["ok", "reason"], "additionalProperties": false,
    ///  "x-order": ["ok", "reason"]}
    /// ```
    ///
    /// Apple applies only the default guardrails to such output, whatever the
    /// session's [`Guardrails`]. A schema applies to [`respond`](Self::respond)
    /// only.
    pub fn json_schema(mut self, schema: &'a str) -> Self {
        self.json_schema = Some(schema);
        self
    }

    /// Whether the schema is also written into the prompt (the default), which
    /// helps the model follow it at the cost of tokens.
    pub fn include_schema_in_prompt(mut self, include: bool) -> Self {
        self.include_schema_in_prompt = include;
        self
    }

    /// Lets `token` cancel the request.
    pub fn cancellation(mut self, token: &'a CancellationToken) -> Self {
        self.cancellation = Some(token);
        self
    }

    /// Generates the complete response.
    ///
    /// # Errors
    ///
    /// [`ErrorKind::Cancelled`] if the token was cancelled before the request
    /// returned, whatever else happened. A request the framework stopped
    /// returns once the framework has taken it out of the transcript, which
    /// takes up to two seconds. Otherwise [`ErrorKind::InvalidInput`]
    /// for an empty prompt, a NUL byte, an option out of range, or an image
    /// that does not decode or is too large ([`Error::detail`] says which);
    /// [`ErrorKind::UnsupportedOs`] for an image before macOS 27 or iOS 27, or
    /// with a bridge built with an SDK before 27;
    /// [`ErrorKind::UnsupportedCapability`] for an image the on-device model
    /// does not take;
    /// [`ErrorKind::InvalidSchema`] for a schema that does not decode or nests
    /// too deep; [`ErrorKind::ConcurrentRequests`] if the session's previous
    /// request did not end in time; and any error of the framework.
    pub fn respond(self) -> Result<Response> {
        self.run::<NoChunks>(None)
    }

    /// Streams the response, and returns it whole.
    ///
    /// `on_event` runs on a thread of the framework while this call blocks;
    /// the events add up to the returned text. Keep it short: it holds up the
    /// stream. If it panics, the request is cancelled and the panic resumes on
    /// the calling thread.
    ///
    /// # Errors
    ///
    /// As [`respond`](Self::respond), and [`ErrorKind::InvalidInput`] for a
    /// request with a JSON schema.
    pub fn stream<F>(self, mut on_event: F) -> Result<Response>
    where
        F: FnMut(StreamEvent<'_>) + Send,
    {
        self.run(Some(&mut on_event))
    }

    /// Runs the request. A cancelled token wins over any other result.
    fn run<F>(self, on_chunk: Option<&mut F>) -> Result<Response>
    where
        F: FnMut(StreamEvent<'_>) + Send,
    {
        let result = self.execute(on_chunk);
        cancelled_or(result, self.cancellation)
    }

    fn execute<F>(self, on_chunk: Option<&mut F>) -> Result<Response>
    where
        F: FnMut(StreamEvent<'_>) + Send,
    {
        if on_chunk.is_some() && self.json_schema.is_some() {
            return Err(Error::invalid_input(
                "a request with a JSON schema cannot stream",
            ));
        }
        if self.prompt.is_empty() {
            return Err(Error::invalid_input("the prompt is empty"));
        }
        let prompt = c_string(self.prompt, "the prompt")?;
        let schema = self
            .json_schema
            .map(|schema| c_string(schema, "the JSON schema"))
            .transpose()?;
        if self
            .json_schema
            .is_some_and(|schema| nests_deeper_than(schema, MAX_SCHEMA_DEPTH))
        {
            return Err(Error::with_detail(
                ErrorKind::InvalidSchema,
                format!("the JSON schema nests more than {MAX_SCHEMA_DEPTH} levels deep"),
            ));
        }
        let options = self.options.to_raw()?;

        let request = RequestHandle::new()?;
        let _registration = self
            .cancellation
            .map(|token| token.register(&request))
            .transpose()?;
        for (index, image) in self.images.iter().enumerate() {
            // Decoding cannot be interrupted, so look between the images.
            if self
                .cancellation
                .is_some_and(CancellationToken::is_cancelled)
            {
                return Err(Error::new(ErrorKind::Cancelled));
            }
            add_image(&request, image, index + 1)?;
        }
        let _turn = self
            .session
            .gate
            .acquire(CONCURRENT_REQUEST_WAIT, self.cancellation)?;
        let streaming = on_chunk.is_some();
        let context = CallContext::<F>::new(request.as_ptr(), on_chunk);
        let user_data = context.user_data();
        let session = self.session.ptr.as_ptr();

        // SAFETY: the session, the request, and the C strings outlive the
        // request, because `wait` blocks until its terminal callback; the
        // trampolines match the context's type.
        unsafe {
            if streaming {
                ffi::fm_session_stream(
                    session,
                    request.as_ptr(),
                    prompt.as_ptr(),
                    options.sampling_mode,
                    options.top_k,
                    options.probability_threshold,
                    options.has_seed,
                    options.seed,
                    options.has_temperature,
                    options.temperature,
                    options.maximum_response_tokens,
                    user_data,
                    chunk_trampoline::<F>,
                    done_trampoline::<F>,
                    error_trampoline::<F>,
                );
            } else {
                ffi::fm_session_respond(
                    session,
                    request.as_ptr(),
                    prompt.as_ptr(),
                    options.sampling_mode,
                    options.top_k,
                    options.probability_threshold,
                    options.has_seed,
                    options.seed,
                    options.has_temperature,
                    options.temperature,
                    options.maximum_response_tokens,
                    schema
                        .as_ref()
                        .map_or(ptr::null(), |schema| schema.as_ptr()),
                    self.include_schema_in_prompt,
                    user_data,
                    done_trampoline::<F>,
                    error_trampoline::<F>,
                );
            }
        }

        into_result(context.wait())
    }
}

/// Adds `image`, the request's `number`th, to the prompt of `request`, which
/// has not started.
fn add_image(request: &RequestHandle, image: &Image<'_>, number: usize) -> Result<()> {
    let bytes = image.bytes();
    let mut message: *mut c_char = ptr::null_mut();
    // SAFETY: the request is alive, the bridge copies the `len` readable
    // bytes, and `message` receives a string it allocated, or stays NULL.
    let status = unsafe {
        ffi::fm_request_add_image(request.as_ptr(), bytes.as_ptr(), bytes.len(), &mut message)
    };
    // SAFETY: `message` is NULL or a string the bridge allocated.
    let message = unsafe { take_bridge_string(message) }.unwrap_or_default();
    match status {
        ffi::status::OK => Ok(()),
        ffi::status::INVALID_INPUT => {
            Err(Error::invalid_input(&format!("image {number}: {message}")))
        }
        _ => Err(error_from_status(status, &message, -1, -1)),
    }
}

/// `result`, unless the token was cancelled: a cancel that came before the
/// request returned wins over any outcome, including one the bridge reported
/// after its own last check for a cancel.
fn cancelled_or<T>(result: Result<T>, cancellation: Option<&CancellationToken>) -> Result<T> {
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        Err(Error::new(ErrorKind::Cancelled))
    } else {
        result
    }
}

/// Whether `text` nests JSON objects and arrays deeper than `limit`, ignoring
/// brackets inside string literals. It scans without recursion, so any input
/// is safe to check.
fn nests_deeper_than(text: &str, limit: usize) -> bool {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for byte in text.bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > limit {
                    return true;
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    false
}

/// The request's result as the bridge reported it.
fn into_result(outcome: Outcome) -> Result<Response> {
    match outcome {
        Outcome::Done {
            text,
            input_tokens,
            output_tokens,
        } => Ok(Response {
            text,
            usage: usage(input_tokens, output_tokens),
        }),
        Outcome::Failed(error) => Err(error),
    }
}

/// The streaming callback type of a request that does not stream.
type NoChunks = fn(StreamEvent<'_>);

fn usage(input_tokens: i64, output_tokens: i64) -> Option<Usage> {
    Some(Usage {
        input_tokens: u64::try_from(input_tokens).ok()?,
        output_tokens: u64::try_from(output_tokens).ok()?,
    })
}

/// `text` as a C string, or an invalid-input error naming `what`.
pub(crate) fn c_string(text: &str, what: &str) -> Result<CString> {
    CString::new(text).map_err(|_| {
        Error::with_detail(
            ErrorKind::InvalidInput,
            format!("{what} contains a NUL byte"),
        )
    })
}

/// Copies and frees a string the bridge allocated.
///
/// # Safety
///
/// `ptr` must be NULL or a string the bridge allocated and nothing else frees.
unsafe fn take_bridge_string(ptr: *mut c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller guarantees a NUL-terminated string from the bridge.
    let text = unsafe { CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    // SAFETY: the bridge allocated it, and this is its only free.
    unsafe { ffi::fm_free_string(ptr) };
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_needs_both_counts() {
        assert_eq!(
            usage(12, 34),
            Some(Usage {
                input_tokens: 12,
                output_tokens: 34,
            })
        );
        assert_eq!(usage(-1, 34), None);
        assert_eq!(usage(12, -1), None);
    }

    fn done(text: &str) -> Outcome {
        Outcome::Done {
            text: text.to_owned(),
            input_tokens: 5,
            output_tokens: 7,
        }
    }

    #[test]
    fn a_completed_response_is_returned() {
        let token = CancellationToken::new();
        let response = cancelled_or(into_result(done("verdict")), Some(&token)).unwrap();
        assert_eq!(response.text, "verdict");
        assert_eq!(
            response.usage,
            Some(Usage {
                input_tokens: 5,
                output_tokens: 7,
            })
        );
        let response = cancelled_or(into_result(done("verdict")), None).unwrap();
        assert_eq!(response.text, "verdict");
    }

    #[test]
    fn a_failure_keeps_its_kind_while_the_token_is_not_cancelled() {
        let token = CancellationToken::new();
        let failed = Outcome::Failed(Error::new(ErrorKind::GuardrailViolation));
        let error = cancelled_or(into_result(failed), Some(&token)).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::GuardrailViolation);
    }

    #[test]
    fn a_cancel_before_the_request_returns_wins_over_any_outcome() {
        let token = CancellationToken::new();
        token.cancel();
        let outcomes = [
            into_result(done("verdict")),
            into_result(Outcome::Failed(Error::new(ErrorKind::GuardrailViolation))),
            Err(Error::invalid_input("the prompt is empty")),
            Err(Error::new(ErrorKind::ConcurrentRequests)),
        ];
        for result in outcomes {
            let error = cancelled_or(result, Some(&token)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Cancelled);
        }
    }

    #[test]
    fn schema_nesting_is_measured_outside_strings() {
        let flat = r#"{"title":"V","type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false,"x-order":["ok"]}"#;
        assert!(!nests_deeper_than(flat, MAX_SCHEMA_DEPTH));
        assert!(nests_deeper_than(flat, 2));

        let deep = format!(
            "{}{}",
            "[".repeat(MAX_SCHEMA_DEPTH + 1),
            "]".repeat(MAX_SCHEMA_DEPTH + 1)
        );
        assert!(nests_deeper_than(&deep, MAX_SCHEMA_DEPTH));
        let at_limit = format!(
            "{}{}",
            "{".repeat(MAX_SCHEMA_DEPTH),
            "}".repeat(MAX_SCHEMA_DEPTH)
        );
        assert!(!nests_deeper_than(&at_limit, MAX_SCHEMA_DEPTH));

        let quoted = format!(
            r#"{{"description":"{}\"{}"}}"#,
            "[".repeat(200),
            "{".repeat(200)
        );
        assert!(!nests_deeper_than(&quoted, MAX_SCHEMA_DEPTH));

        let escaped_backslash = r#"{"a":"x\\","b":[[[]]]}"#;
        assert!(nests_deeper_than(escaped_backslash, 3));
        assert!(!nests_deeper_than(escaped_backslash, 4));

        // Closing brackets lower the depth again, and a closer without an
        // opener neither panics nor lowers it below zero.
        let siblings = format!("[{}[]]", "[],".repeat(MAX_SCHEMA_DEPTH));
        assert!(!nests_deeper_than(&siblings, 2));
        assert!(!nests_deeper_than("]]]{}", 1));
        assert!(nests_deeper_than("]]][[", 1));
    }

    /// A session that never reaches the bridge: only requests that fail before
    /// the bindings create the request may run on it, and it is never dropped,
    /// so the bridge never releases it.
    fn session_without_bridge() -> std::mem::ManuallyDrop<LanguageModelSession> {
        std::mem::ManuallyDrop::new(LanguageModelSession {
            ptr: NonNull::dangling(),
            gate: SessionGate::default(),
        })
    }

    #[test]
    fn a_cancelled_token_wins_over_invalid_input_on_both_entry_points() {
        let session = session_without_bridge();
        let kind = |result: Result<Response>| result.unwrap_err().kind();

        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let empty = session.request("").cancellation(&cancelled).respond();
        assert_eq!(kind(empty), ErrorKind::Cancelled);
        let nul = session.request("a\0b").cancellation(&cancelled).respond();
        assert_eq!(kind(nul), ErrorKind::Cancelled);
        let streamed = session
            .request("x")
            .json_schema("{}")
            .cancellation(&cancelled)
            .stream(|_| {});
        assert_eq!(kind(streamed), ErrorKind::Cancelled);

        let live = CancellationToken::new();
        let empty = session.request("").cancellation(&live).respond();
        assert_eq!(kind(empty), ErrorKind::InvalidInput);
        let streamed = session
            .request("x")
            .json_schema("{}")
            .cancellation(&live)
            .stream(|_| {});
        assert_eq!(kind(streamed), ErrorKind::InvalidInput);
    }

    #[test]
    fn a_too_deeply_nested_schema_is_refused_before_the_bridge() {
        let session = session_without_bridge();
        let deep = format!(
            "{}{}",
            "[".repeat(MAX_SCHEMA_DEPTH + 1),
            "]".repeat(MAX_SCHEMA_DEPTH + 1)
        );
        let error = session
            .request("Hello")
            .json_schema(&deep)
            .respond()
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidSchema);
        assert_eq!(
            error.detail(),
            Some("the JSON schema nests more than 64 levels deep")
        );
    }

    #[test]
    fn an_image_needs_a_prompt_with_text() {
        let session = session_without_bridge();
        let images = [Image::new(b"not decoded")];
        let error = session.request("").images(&images).respond().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert_eq!(error.detail(), Some("the prompt is empty"));
    }

    #[test]
    fn a_request_with_images_is_still_copy_and_send() {
        fn check<T: Copy + Send + Sync>(_: &T) {}
        let session = session_without_bridge();
        let images = [Image::new(&[])];
        check(&session.request("Hello").images(&images));
    }

    #[test]
    fn nul_bytes_are_invalid_input() {
        let error = c_string("a\0b", "the prompt").unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert_eq!(error.detail(), Some("the prompt contains a NUL byte"));
    }
}
