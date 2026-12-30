// One request's lifecycle across the bridge: its handle, its cancellation, the
// callbacks that report it, and the wait for its end.
//
// The bridge calls back on its own threads. The caller blocks until the
// request's terminal callback, which the bridge sends exactly once and after
// every other callback of the request, so a callback borrowed from the
// caller's stack is only ever called while the caller waits. The context the
// callbacks reach is shared through an `Arc`: the bridge's reference ends in
// the terminal callback, so the caller may return and drop its own reference
// while that callback is still unwinding.

use crate::error::{Error, ErrorKind, Result, UnavailableReason};
use crate::ffi;
use std::any::Any;
use std::borrow::Cow;
use std::fmt;
use std::os::raw::c_void;
use std::panic::{self, AssertUnwindSafe};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Locks a mutex whose data stays consistent across a panic.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The UTF-8 text of a buffer the bridge passed. The bridge passes a NULL
/// pointer for an empty buffer.
///
/// # Safety
///
/// `bytes` must be NULL or point to `len` readable bytes for `'a`.
pub(crate) unsafe fn text_from_raw<'a>(bytes: *const u8, len: usize) -> Cow<'a, str> {
    if bytes.is_null() || len == 0 {
        return Cow::Borrowed("");
    }
    // SAFETY: the caller guarantees `len` readable bytes at `bytes`.
    let slice = unsafe { std::slice::from_raw_parts(bytes, len) };
    String::from_utf8_lossy(slice)
}

/// Maps a status the bridge reported to an error.
pub(crate) fn error_from_status(
    status: i32,
    message: &str,
    context_size: i64,
    token_count: i64,
) -> Error {
    let kind = match status {
        ffi::status::CANCELLED => ErrorKind::Cancelled,
        ffi::status::EXCEEDED_CONTEXT_WINDOW_SIZE => ErrorKind::ExceededContextWindowSize {
            context_size: u64::try_from(context_size).ok(),
            token_count: u64::try_from(token_count).ok(),
        },
        ffi::status::GUARDRAIL_VIOLATION => ErrorKind::GuardrailViolation,
        ffi::status::REFUSAL => ErrorKind::Refusal,
        ffi::status::RATE_LIMITED => ErrorKind::RateLimited,
        ffi::status::CONCURRENT_REQUESTS => ErrorKind::ConcurrentRequests,
        ffi::status::ASSETS_UNAVAILABLE => ErrorKind::AssetsUnavailable,
        ffi::status::UNSUPPORTED_LANGUAGE_OR_LOCALE => ErrorKind::UnsupportedLanguageOrLocale,
        ffi::status::UNSUPPORTED_GUIDE => ErrorKind::UnsupportedGuide,
        ffi::status::DECODING_FAILURE => ErrorKind::DecodingFailure,
        ffi::status::TIMEOUT => ErrorKind::Timeout,
        ffi::status::UNSUPPORTED_CAPABILITY => ErrorKind::UnsupportedCapability,
        ffi::status::UNSUPPORTED_TRANSCRIPT_CONTENT => ErrorKind::UnsupportedTranscriptContent,
        ffi::status::TRANSCRIPT_MUTATION_WHILE_RESPONDING => {
            ErrorKind::TranscriptMutationWhileResponding
        }
        ffi::status::INVALID_SCHEMA => ErrorKind::InvalidSchema,
        ffi::status::INVALID_INPUT => ErrorKind::InvalidInput,
        ffi::status::UNSUPPORTED_OS => ErrorKind::UnsupportedOs,
        // A failure cannot report success.
        ffi::status::OK => ErrorKind::Internal,
        _ => ErrorKind::Unknown,
    };
    Error::with_detail(kind, message)
}

/// Maps a value of `fm_availability`.
pub(crate) fn unavailable_reason(value: i32) -> Option<UnavailableReason> {
    match value {
        ffi::availability::AVAILABLE => None,
        ffi::availability::APPLE_INTELLIGENCE_NOT_ENABLED => {
            Some(UnavailableReason::AppleIntelligenceNotEnabled)
        }
        ffi::availability::DEVICE_NOT_ELIGIBLE => Some(UnavailableReason::DeviceNotEligible),
        ffi::availability::MODEL_NOT_READY => Some(UnavailableReason::ModelNotReady),
        _ => Some(UnavailableReason::Other),
    }
}

/// The caller's reference to one request in the bridge.
pub(crate) struct RequestHandle {
    ptr: NonNull<c_void>,
}

impl RequestHandle {
    pub(crate) fn new() -> Result<Self> {
        // SAFETY: the bridge returns a retained request or NULL.
        let ptr = unsafe { ffi::fm_request_create() };
        NonNull::new(ptr).map(|ptr| Self { ptr }).ok_or_else(|| {
            Error::with_detail(ErrorKind::Internal, "the bridge returned no request")
        })
    }

    pub(crate) fn as_ptr(&self) -> *mut c_void {
        self.ptr.as_ptr()
    }
}

impl Drop for RequestHandle {
    fn drop(&mut self) {
        // SAFETY: `ptr` holds the reference `fm_request_create` returned, and
        // this is its only release.
        unsafe { ffi::fm_request_release(self.ptr.as_ptr()) }
    }
}

/// A request pointer the token holds while the request runs.
struct ActiveRequest(*mut c_void);

// SAFETY: the bridge's request cancellation is thread-safe, and the pointer is
// registered only while the caller's `RequestHandle` keeps it alive.
unsafe impl Send for ActiveRequest {}

#[derive(Default)]
struct TokenState {
    cancelled: bool,
    active: Vec<ActiveRequest>,
}

/// Cancels the requests it is passed to, from any thread.
///
/// A request whose token is cancelled at any time before the request returns
/// fails with [`ErrorKind::Cancelled`], whatever else happened to it: invalid
/// input, a framework error, or a response the framework had already
/// completed. A cancelled token stays cancelled, so a request started with it
/// afterwards fails at once, and a request cancelled before it starts never
/// reaches the model. One cancelled while it runs returns once the framework
/// has stopped it and taken it out of the session's transcript, which takes up
/// to two seconds, so the session's next request can start right away.
///
/// The framework keeps a request in the session's transcript only if it
/// completed it: a request it stopped or failed leaves the transcript as it
/// was before the request, once the framework has stopped. A request reported
/// as cancelled may still have been completed by the framework, and then the
/// transcript holds its prompt and whole response. To continue without them,
/// start a new session, or restore one from a transcript saved before the
/// request.
///
/// Clones share the same state, so a clone can be moved into a streaming
/// callback or another thread.
#[derive(Clone, Default)]
pub struct CancellationToken {
    state: Arc<Mutex<TokenState>>,
}

impl CancellationToken {
    /// A token that is not cancelled.
    pub fn new() -> Self {
        Self::default()
    }

    /// Cancels every request running with this token, and every later one.
    pub fn cancel(&self) {
        let mut state = lock(&self.state);
        state.cancelled = true;
        for request in &state.active {
            // SAFETY: a registered request stays alive until it deregisters,
            // which needs this lock.
            unsafe { ffi::fm_request_cancel(request.0) };
        }
    }

    /// Whether [`cancel`](Self::cancel) was called.
    pub fn is_cancelled(&self) -> bool {
        lock(&self.state).cancelled
    }

    /// Registers a request until the returned guard drops, or reports that the
    /// token is already cancelled.
    pub(crate) fn register(&self, request: &RequestHandle) -> Result<Registration<'_>> {
        let mut state = lock(&self.state);
        if state.cancelled {
            return Err(Error::new(ErrorKind::Cancelled));
        }
        state.active.push(ActiveRequest(request.as_ptr()));
        Ok(Registration {
            token: self,
            request: request.as_ptr(),
        })
    }
}

impl fmt::Debug for CancellationToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CancellationToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

/// Keeps a request registered with a token. Drop it before the request's
/// handle.
pub(crate) struct Registration<'a> {
    token: &'a CancellationToken,
    request: *mut c_void,
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.token.state);
        if let Some(index) = state
            .active
            .iter()
            .position(|active| active.0 == self.request)
        {
            state.active.swap_remove(index);
        }
    }
}

/// Lets one request at a time run on a session.
///
/// The framework refuses a request made while the session responds, and its
/// `isResponding` cannot be claimed atomically, so a session's requests wait
/// here, up to a deadline, before they reach the bridge.
#[derive(Default)]
pub(crate) struct SessionGate {
    busy: Mutex<bool>,
    idle: Condvar,
}

/// How often a request waiting for the gate checks its token.
const GATE_POLL: Duration = Duration::from_millis(20);

impl SessionGate {
    /// Claims the gate, waiting up to `wait` for the request that holds it.
    /// Fails with [`ErrorKind::ConcurrentRequests`] at the deadline, or with
    /// [`ErrorKind::Cancelled`] once `cancellation` is cancelled.
    pub(crate) fn acquire(
        &self,
        wait: Duration,
        cancellation: Option<&CancellationToken>,
    ) -> Result<GateGuard<'_>> {
        let deadline = Instant::now() + wait;
        let mut busy = lock(&self.busy);
        while *busy {
            if cancellation.is_some_and(CancellationToken::is_cancelled) {
                return Err(Error::new(ErrorKind::Cancelled));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(Error::with_detail(
                    ErrorKind::ConcurrentRequests,
                    "another request on the session did not end in time",
                ));
            }
            let slice = (deadline - now).min(GATE_POLL);
            busy = self
                .idle
                .wait_timeout(busy, slice)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *busy = true;
        Ok(GateGuard { gate: self })
    }
}

/// Holds a session's gate until it drops.
pub(crate) struct GateGuard<'a> {
    gate: &'a SessionGate,
}

impl Drop for GateGuard<'_> {
    fn drop(&mut self) {
        *lock(&self.gate.busy) = false;
        self.gate.idle.notify_one();
    }
}

/// How a request ended.
#[derive(Debug)]
pub(crate) enum Outcome {
    Done {
        text: String,
        input_tokens: i64,
        output_tokens: i64,
    },
    Failed(Error),
}

/// What the callbacks of one request reach. `F` is the streaming callback.
pub(crate) struct CallContext<F> {
    outcome: Mutex<Option<Outcome>>,
    finished: Condvar,
    /// The caller's streaming callback, called only before the terminal
    /// callback.
    on_chunk: Option<*mut F>,
    /// The request, cancelled if the streaming callback panics.
    request: *mut c_void,
    panicked: AtomicBool,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
}

impl<F> CallContext<F> {
    /// A context for `request`, the pointer of a live [`RequestHandle`].
    pub(crate) fn new(request: *mut c_void, on_chunk: Option<&mut F>) -> Arc<Self> {
        Arc::new(Self {
            outcome: Mutex::new(None),
            finished: Condvar::new(),
            on_chunk: on_chunk.map(|callback| callback as *mut F),
            request,
            panicked: AtomicBool::new(false),
            panic: Mutex::new(None),
        })
    }

    /// The bridge's reference to the context, which the terminal callback
    /// takes back.
    pub(crate) fn user_data(self: &Arc<Self>) -> *mut c_void {
        Arc::into_raw(Arc::clone(self)) as *mut c_void
    }

    fn finish(&self, outcome: Outcome) {
        *lock(&self.outcome) = Some(outcome);
        self.finished.notify_all();
    }

    /// Blocks until the terminal callback, then re-raises a panic of the
    /// streaming callback on the calling thread.
    pub(crate) fn wait(&self) -> Outcome {
        let mut slot = lock(&self.outcome);
        let outcome = loop {
            if let Some(outcome) = slot.take() {
                break outcome;
            }
            slot = self
                .finished
                .wait(slot)
                .unwrap_or_else(PoisonError::into_inner);
        };
        drop(slot);
        if let Some(payload) = lock(&self.panic).take() {
            panic::resume_unwind(payload);
        }
        outcome
    }
}

/// Streamed text: an extension of what earlier events delivered, or the whole
/// text so far in place of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamEvent<'a> {
    /// Text that follows what earlier events delivered.
    Append(&'a str),
    /// The whole text so far, replacing what earlier events delivered. The
    /// bindings send it only when the model's output changed text it had
    /// already streamed.
    Replace(&'a str),
}

impl StreamEvent<'_> {
    /// Applies the event to the text the earlier events built.
    pub fn apply_to(&self, text: &mut String) {
        match self {
            Self::Append(appended) => text.push_str(appended),
            Self::Replace(whole) => {
                text.clear();
                text.push_str(whole);
            }
        }
    }
}

/// Reports streamed text to the caller's callback. After the callback panics,
/// it cancels the request and drops the rest of the stream; the caller's
/// thread re-raises the panic when the request ends.
pub(crate) extern "C" fn chunk_trampoline<F>(
    user_data: *mut c_void,
    bytes: *const u8,
    len: usize,
    replace: bool,
) where
    F: FnMut(StreamEvent<'_>) + Send,
{
    // SAFETY: `user_data` is the context's bridge reference, alive until the
    // terminal callback, which follows every chunk.
    let context = unsafe { &*(user_data as *const CallContext<F>) };
    let Some(on_chunk) = context.on_chunk else {
        return;
    };
    if context.panicked.load(Ordering::Acquire) {
        return;
    }
    // SAFETY: the bridge passes `len` readable bytes, or NULL.
    let text = unsafe { text_from_raw(bytes, len) };
    let event = if replace {
        StreamEvent::Replace(&text)
    } else {
        StreamEvent::Append(&text)
    };
    // SAFETY: the caller's callback outlives the request, and the bridge calls
    // chunks one at a time.
    let result = panic::catch_unwind(AssertUnwindSafe(|| unsafe { (*on_chunk)(event) }));
    if let Err(payload) = result {
        context.panicked.store(true, Ordering::Release);
        *lock(&context.panic) = Some(payload);
        // SAFETY: the caller's request handle outlives the request.
        unsafe { ffi::fm_request_cancel(context.request) };
    }
}

/// Reports a request's success and ends the bridge's reference to the context.
pub(crate) extern "C" fn done_trampoline<F>(
    user_data: *mut c_void,
    bytes: *const u8,
    len: usize,
    input_tokens: i64,
    output_tokens: i64,
) {
    // SAFETY: `user_data` is the context's bridge reference, and the bridge
    // sends one terminal callback.
    let context = unsafe { Arc::from_raw(user_data as *const CallContext<F>) };
    // SAFETY: the bridge passes `len` readable bytes, or NULL.
    let text = unsafe { text_from_raw(bytes, len) }.into_owned();
    context.finish(Outcome::Done {
        text,
        input_tokens,
        output_tokens,
    });
}

/// Reports a request's failure and ends the bridge's reference to the context.
pub(crate) extern "C" fn error_trampoline<F>(
    user_data: *mut c_void,
    status: i32,
    message: *const u8,
    message_len: usize,
    context_size: i64,
    token_count: i64,
) {
    // SAFETY: `user_data` is the context's bridge reference, and the bridge
    // sends one terminal callback.
    let context = unsafe { Arc::from_raw(user_data as *const CallContext<F>) };
    // SAFETY: the bridge passes `message_len` readable bytes, or NULL.
    let message = unsafe { text_from_raw(message, message_len) };
    let error = error_from_status(status, &message, context_size, token_count);
    context.finish(Outcome::Failed(error));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    /// The trampolines for a callback's type, as the bridge receives them.
    fn trampolines_for<F>(_: &F) -> (ffi::ChunkCallback, ffi::DoneCallback, ffi::ErrorCallback)
    where
        F: FnMut(StreamEvent<'_>) + Send,
    {
        (
            chunk_trampoline::<F>,
            done_trampoline::<F>,
            error_trampoline::<F>,
        )
    }

    struct BridgeSide(*mut c_void);

    // SAFETY: the test hands the bridge's reference to one thread, as the
    // bridge does.
    unsafe impl Send for BridgeSide {}

    #[test]
    fn the_gate_lets_one_request_through_at_a_time() {
        let gate = SessionGate::default();
        let held = gate.acquire(Duration::ZERO, None).unwrap();
        let error = gate
            .acquire(Duration::from_millis(50), None)
            .err()
            .expect("a held gate must refuse a second request at the deadline");
        assert_eq!(error.kind(), ErrorKind::ConcurrentRequests);
        drop(held);
        assert!(gate.acquire(Duration::ZERO, None).is_ok());
    }

    #[test]
    fn a_waiting_request_takes_the_gate_when_it_is_released() {
        let gate = Arc::new(SessionGate::default());
        let held = gate.acquire(Duration::ZERO, None).unwrap();
        let waiter = {
            let gate = Arc::clone(&gate);
            thread::spawn(move || gate.acquire(Duration::from_secs(5), None).map(|_| ()))
        };
        thread::sleep(Duration::from_millis(50));
        drop(held);
        waiter.join().unwrap().unwrap();
    }

    #[test]
    fn a_cancelled_token_stops_the_wait_for_the_gate() {
        let gate = Arc::new(SessionGate::default());
        let held = gate.acquire(Duration::ZERO, None).unwrap();
        let token = CancellationToken::new();
        let waiter = {
            let gate = Arc::clone(&gate);
            let token = token.clone();
            thread::spawn(move || {
                let started = Instant::now();
                let result = gate
                    .acquire(Duration::from_secs(5), Some(&token))
                    .map(|_| ());
                (result, started.elapsed())
            })
        };
        thread::sleep(Duration::from_millis(50));
        token.cancel();
        let (result, waited) = waiter.join().unwrap();
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Cancelled);
        assert!(
            waited < Duration::from_secs(5),
            "the cancel ended the wait early"
        );
        drop(held);
    }

    #[test]
    fn callbacks_from_another_thread_reach_the_caller() {
        let mut shown = String::new();
        let mut on_chunk = |event: StreamEvent<'_>| event.apply_to(&mut shown);
        let (chunk, done, _) = trampolines_for(&on_chunk);
        // The request pointer is used only when the callback panics.
        let context = CallContext::new(std::ptr::null_mut(), Some(&mut on_chunk));
        let bridge = BridgeSide(context.user_data());

        let bridge = thread::spawn(move || {
            let user_data = bridge;
            for (text, replace) in [("Hel", false), ("lo", false), ("Help", true), ("!", false)] {
                chunk(user_data.0, text.as_ptr(), text.len(), replace);
            }
            // An empty chunk arrives as a NULL pointer.
            chunk(user_data.0, std::ptr::null(), 0, false);
            done(user_data.0, "Help!".as_ptr(), 5, 12, 3);
        });
        let outcome = context.wait();
        bridge.join().unwrap();

        match outcome {
            Outcome::Done {
                text,
                input_tokens,
                output_tokens,
            } => {
                assert_eq!(text, "Help!");
                assert_eq!((input_tokens, output_tokens), (12, 3));
            }
            Outcome::Failed(error) => panic!("unexpected failure: {error:?}"),
        }
        assert_eq!(
            Arc::strong_count(&context),
            1,
            "the bridge's reference ended"
        );
        drop(context);
        assert_eq!(shown, "Help!");
    }

    #[test]
    fn a_failure_reaches_the_caller_with_its_kind() {
        let context = CallContext::<fn(StreamEvent<'_>)>::new(std::ptr::null_mut(), None);
        let user_data = context.user_data();
        let message = "flagged";
        error_trampoline::<fn(StreamEvent<'_>)>(
            user_data,
            ffi::status::GUARDRAIL_VIOLATION,
            message.as_ptr(),
            message.len(),
            -1,
            -1,
        );
        match context.wait() {
            Outcome::Failed(error) => {
                assert_eq!(error.kind(), ErrorKind::GuardrailViolation);
                assert_eq!(error.detail(), Some("flagged"));
            }
            Outcome::Done { .. } => panic!("a failure must not succeed"),
        }
        assert_eq!(Arc::strong_count(&context), 1);
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_panicking_callback_resumes_on_the_caller_and_sees_no_more_chunks() {
        let request = RequestHandle::new().unwrap();
        let mut calls = 0;
        let mut on_chunk = |_: StreamEvent<'_>| {
            calls += 1;
            panic!("callback panic");
        };
        let (chunk, _, error) = trampolines_for(&on_chunk);
        let context = CallContext::new(request.as_ptr(), Some(&mut on_chunk));
        let user_data = context.user_data();

        chunk(user_data, "a".as_ptr(), 1, false);
        chunk(user_data, "b".as_ptr(), 1, false);
        error(
            user_data,
            ffi::status::CANCELLED,
            std::ptr::null(),
            0,
            -1,
            -1,
        );

        let payload = panic::catch_unwind(AssertUnwindSafe(|| context.wait()))
            .expect_err("the callback's panic must resume on the caller");
        assert_eq!(payload.downcast_ref::<&str>(), Some(&"callback panic"));
        assert_eq!(calls, 1, "no chunk reaches a callback that panicked");
    }

    #[test]
    fn statuses_map_to_their_kinds() {
        let cases = [
            (ffi::status::CANCELLED, ErrorKind::Cancelled),
            (
                ffi::status::GUARDRAIL_VIOLATION,
                ErrorKind::GuardrailViolation,
            ),
            (ffi::status::REFUSAL, ErrorKind::Refusal),
            (ffi::status::RATE_LIMITED, ErrorKind::RateLimited),
            (
                ffi::status::CONCURRENT_REQUESTS,
                ErrorKind::ConcurrentRequests,
            ),
            (
                ffi::status::ASSETS_UNAVAILABLE,
                ErrorKind::AssetsUnavailable,
            ),
            (
                ffi::status::UNSUPPORTED_LANGUAGE_OR_LOCALE,
                ErrorKind::UnsupportedLanguageOrLocale,
            ),
            (ffi::status::UNSUPPORTED_GUIDE, ErrorKind::UnsupportedGuide),
            (ffi::status::DECODING_FAILURE, ErrorKind::DecodingFailure),
            (ffi::status::TIMEOUT, ErrorKind::Timeout),
            (
                ffi::status::UNSUPPORTED_CAPABILITY,
                ErrorKind::UnsupportedCapability,
            ),
            (
                ffi::status::UNSUPPORTED_TRANSCRIPT_CONTENT,
                ErrorKind::UnsupportedTranscriptContent,
            ),
            (
                ffi::status::TRANSCRIPT_MUTATION_WHILE_RESPONDING,
                ErrorKind::TranscriptMutationWhileResponding,
            ),
            (ffi::status::INVALID_SCHEMA, ErrorKind::InvalidSchema),
            (ffi::status::INVALID_INPUT, ErrorKind::InvalidInput),
            (ffi::status::UNSUPPORTED_OS, ErrorKind::UnsupportedOs),
            (ffi::status::OK, ErrorKind::Internal),
            (255, ErrorKind::Unknown),
        ];
        for (status, kind) in cases {
            assert_eq!(error_from_status(status, "", -1, -1).kind(), kind);
        }
    }

    #[test]
    fn context_overflow_keeps_known_sizes_only() {
        let error = error_from_status(ffi::status::EXCEEDED_CONTEXT_WINDOW_SIZE, "x", 4096, 5000);
        assert_eq!(
            error.kind(),
            ErrorKind::ExceededContextWindowSize {
                context_size: Some(4096),
                token_count: Some(5000),
            }
        );
        assert_eq!(error.detail(), Some("x"));
        let error = error_from_status(ffi::status::EXCEEDED_CONTEXT_WINDOW_SIZE, "", -1, -1);
        assert_eq!(
            error.kind(),
            ErrorKind::ExceededContextWindowSize {
                context_size: None,
                token_count: None,
            }
        );
        assert_eq!(error.detail(), None);
    }

    #[test]
    fn display_leaves_the_detail_out() {
        let error = error_from_status(ffi::status::GUARDRAIL_VIOLATION, "quoted text", -1, -1);
        assert!(!error.to_string().contains("quoted text"));
        assert!(format!("{error:?}").contains("quoted text"));
    }

    #[test]
    fn availability_values_map_to_reasons() {
        assert_eq!(unavailable_reason(ffi::availability::AVAILABLE), None);
        assert_eq!(
            unavailable_reason(ffi::availability::APPLE_INTELLIGENCE_NOT_ENABLED),
            Some(UnavailableReason::AppleIntelligenceNotEnabled)
        );
        assert_eq!(
            unavailable_reason(ffi::availability::DEVICE_NOT_ELIGIBLE),
            Some(UnavailableReason::DeviceNotEligible)
        );
        assert_eq!(
            unavailable_reason(ffi::availability::MODEL_NOT_READY),
            Some(UnavailableReason::ModelNotReady)
        );
        assert_eq!(unavailable_reason(4), Some(UnavailableReason::Other));
    }

    #[test]
    fn stream_events_rebuild_the_text() {
        let mut text = String::new();
        StreamEvent::Append("Hel").apply_to(&mut text);
        StreamEvent::Append("lo").apply_to(&mut text);
        assert_eq!(text, "Hello");
        StreamEvent::Replace("Help").apply_to(&mut text);
        assert_eq!(text, "Help");
    }

    #[test]
    fn empty_buffers_read_as_empty_text() {
        // SAFETY: a NULL pointer is allowed.
        assert_eq!(unsafe { text_from_raw(std::ptr::null(), 3) }, "");
        let bytes = "été".as_bytes();
        // SAFETY: the slice is readable for its length.
        assert_eq!(unsafe { text_from_raw(bytes.as_ptr(), bytes.len()) }, "été");
    }
}
