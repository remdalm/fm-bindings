// The on-device model: its availability, context window, and token counts.

use crate::call::{error_from_status, lock, text_from_raw, unavailable_reason};
use crate::error::{Error, ErrorKind, Result, UnavailableReason};
use crate::ffi;
use crate::session::c_string;
use std::os::raw::c_void;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

/// Whether the on-device model can respond.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Availability {
    /// The model is ready.
    Available,
    /// The model is unavailable, for this reason.
    Unavailable(UnavailableReason),
}

impl Availability {
    /// Whether the model is ready.
    pub fn is_available(self) -> bool {
        self == Self::Available
    }
}

/// The on-device model's availability.
///
/// # Examples
///
/// ```no_run
/// use fm_bindings::{Availability, UnavailableReason};
///
/// match fm_bindings::availability() {
///     Availability::Available => println!("ready"),
///     Availability::Unavailable(UnavailableReason::ModelNotReady) => println!("downloading"),
///     Availability::Unavailable(reason) => println!("unavailable: {reason}"),
/// }
/// ```
pub fn availability() -> Availability {
    // SAFETY: the bridge's availability takes no arguments.
    let value = unsafe { ffi::fm_availability() };
    match unavailable_reason(value) {
        None => Availability::Available,
        Some(reason) => Availability::Unavailable(reason),
    }
}

/// Fails with [`ErrorKind::Unavailable`] unless the model is available.
pub(crate) fn ensure_available() -> Result<()> {
    match availability() {
        Availability::Available => Ok(()),
        Availability::Unavailable(reason) => Err(Error::new(ErrorKind::Unavailable(reason))),
    }
}

/// The on-device model's context window in tokens: everything one request
/// carries (instructions, history, prompt, schema) and its response must fit
/// in it. `None` when the bridge was built with an SDK before 26.4.
pub fn context_size() -> Option<usize> {
    // SAFETY: the bridge's context size takes no arguments.
    let size = unsafe { ffi::fm_context_size() };
    usize::try_from(size).ok()
}

/// Whether requests can carry images ([`Request::images`](crate::Request::images)):
/// `true` on macOS 27 or iOS 27 with a bridge built with SDK 27 or later, when
/// the on-device model takes them. It does not say that the model is ready:
/// see [`availability`].
pub fn supports_images() -> bool {
    // SAFETY: the bridge's image support takes no arguments.
    unsafe { ffi::fm_supports_images() }
}

/// The tokens `prompt` takes as a prompt. The count covers text only: the
/// tokens of a request's images show in [`Response::usage`](crate::Response::usage).
///
/// # Errors
///
/// [`ErrorKind::UnsupportedOs`] before macOS 26.4 or iOS 26.4, or with a bridge
/// built with an SDK before 26.4; [`ErrorKind::InvalidInput`] for a NUL byte;
/// and any error of the framework.
pub fn prompt_token_count(prompt: &str) -> Result<usize> {
    token_count(ffi::token_count_kind::PROMPT, prompt, "the prompt")
}

/// The tokens `instructions` take as instructions. Errors as
/// [`prompt_token_count`].
pub fn instructions_token_count(instructions: &str) -> Result<usize> {
    token_count(
        ffi::token_count_kind::INSTRUCTIONS,
        instructions,
        "the instructions",
    )
}

struct CountContext {
    result: Mutex<Option<Result<usize>>>,
    finished: Condvar,
}

fn token_count(kind: i32, text: &str, what: &str) -> Result<usize> {
    let text = c_string(text, what)?;
    let context = Arc::new(CountContext {
        result: Mutex::new(None),
        finished: Condvar::new(),
    });
    let user_data = Arc::into_raw(Arc::clone(&context)) as *mut c_void;
    // SAFETY: `text` is a C string alive for the call, which copies it, and
    // the bridge reports once to `count_trampoline` with `user_data`.
    unsafe { ffi::fm_token_count(kind, text.as_ptr(), user_data, count_trampoline) };

    let mut slot = lock(&context.result);
    loop {
        if let Some(result) = slot.take() {
            return result;
        }
        slot = context
            .finished
            .wait(slot)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

extern "C" fn count_trampoline(
    user_data: *mut c_void,
    count: i64,
    status: i32,
    message: *const u8,
    message_len: usize,
) {
    // SAFETY: `user_data` is the context's bridge reference, and the bridge
    // reports once.
    let context = unsafe { Arc::from_raw(user_data as *const CountContext) };
    let result = if status == ffi::status::OK {
        usize::try_from(count).map_err(|_| {
            Error::with_detail(ErrorKind::Internal, "the bridge reported a negative count")
        })
    } else {
        // SAFETY: the bridge passes `message_len` readable bytes, or NULL.
        let message = unsafe { text_from_raw(message, message_len) };
        Err(error_from_status(status, &message, -1, -1))
    };
    *lock(&context.result) = Some(result);
    context.finished.notify_all();
}
