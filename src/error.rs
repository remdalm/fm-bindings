// Error types for Foundation Models bindings

use std::fmt;

/// Why the on-device model is unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UnavailableReason {
    /// Apple Intelligence is turned off in System Settings.
    AppleIntelligenceNotEnabled,
    /// The device does not support Apple Intelligence.
    DeviceNotEligible,
    /// The model is not ready yet, for example while it downloads.
    ModelNotReady,
    /// A reason this version of the bindings does not know.
    Other,
}

impl fmt::Display for UnavailableReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::AppleIntelligenceNotEnabled => "Apple Intelligence is not enabled",
            Self::DeviceNotEligible => "the device is not eligible for Apple Intelligence",
            Self::ModelNotReady => "the model is not ready",
            Self::Other => "the model is unavailable",
        })
    }
}

/// What went wrong, without the framework's diagnostic text.
///
/// The variants follow the framework's errors: `LanguageModelSession.GenerationError`
/// for an app built with an SDK before 27, and `LanguageModelError`,
/// `LanguageModelSession.Error`, and `SystemLanguageModel.Error` for one built
/// with SDK 27 or later and running on a 27 OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorKind {
    /// The on-device model is unavailable.
    Unavailable(UnavailableReason),
    /// The request was cancelled through its [`CancellationToken`](crate::CancellationToken).
    Cancelled,
    /// The instructions, history, prompt, schema, and response exceed the
    /// context window. The sizes are known on a 27 OS with an app built with
    /// SDK 27 or later.
    ExceededContextWindowSize {
        /// The context window in tokens.
        context_size: Option<u64>,
        /// The tokens the request needed.
        token_count: Option<u64>,
    },
    /// The guardrails flagged the instructions, the prompt, or the response.
    GuardrailViolation,
    /// The model refused the request.
    Refusal,
    /// The system limited the app's requests, for example in the background.
    RateLimited,
    /// The session was still responding to another request.
    ConcurrentRequests,
    /// The model's assets are unavailable.
    AssetsUnavailable,
    /// The model does not support the request's language or locale.
    UnsupportedLanguageOrLocale,
    /// The schema uses a generation guide the model does not support.
    UnsupportedGuide,
    /// The model's output did not decode as the schema's content.
    DecodingFailure,
    /// The request took too long.
    Timeout,
    /// The model lacks a capability the request needs.
    UnsupportedCapability,
    /// The transcript holds content the model cannot use.
    UnsupportedTranscriptContent,
    /// The transcript changed while the session was responding.
    TranscriptMutationWhileResponding,
    /// The JSON schema did not decode as a `GenerationSchema`, or nests JSON
    /// objects and arrays more than 64 levels deep.
    InvalidSchema,
    /// The transcript JSON did not decode as a `Transcript`.
    InvalidTranscript,
    /// An argument was invalid, for example a string with a NUL byte or an
    /// image that does not decode.
    InvalidInput,
    /// The operation needs a newer OS, or a bridge built with a newer SDK.
    UnsupportedOs,
    /// An error this version of the bindings does not know.
    Unknown,
    /// The bridge failed unexpectedly.
    Internal,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(reason) => write!(f, "Foundation Models is unavailable: {reason}"),
            Self::Cancelled => f.write_str("the request was cancelled"),
            Self::ExceededContextWindowSize {
                context_size: Some(context_size),
                token_count: Some(token_count),
            } => write!(
                f,
                "the request needs {token_count} tokens, more than the context window of {context_size}"
            ),
            Self::ExceededContextWindowSize { .. } => {
                f.write_str("the request exceeds the context window")
            }
            Self::GuardrailViolation => f.write_str("the guardrails flagged the content"),
            Self::Refusal => f.write_str("the model refused the request"),
            Self::RateLimited => f.write_str("the system rate-limited the request"),
            Self::ConcurrentRequests => {
                f.write_str("the session is still responding to another request")
            }
            Self::AssetsUnavailable => f.write_str("the model's assets are unavailable"),
            Self::UnsupportedLanguageOrLocale => {
                f.write_str("the model does not support the language or locale")
            }
            Self::UnsupportedGuide => {
                f.write_str("the schema uses an unsupported generation guide")
            }
            Self::DecodingFailure => f.write_str("the model's output did not decode"),
            Self::Timeout => f.write_str("the request timed out"),
            Self::UnsupportedCapability => f.write_str("the model lacks a needed capability"),
            Self::UnsupportedTranscriptContent => {
                f.write_str("the transcript holds unsupported content")
            }
            Self::TranscriptMutationWhileResponding => {
                f.write_str("the transcript changed while the session was responding")
            }
            Self::InvalidSchema => f.write_str("the JSON schema is invalid"),
            Self::InvalidTranscript => f.write_str("the transcript JSON is invalid"),
            Self::InvalidInput => f.write_str("invalid input"),
            Self::UnsupportedOs => f.write_str("the operation needs a newer OS or SDK"),
            Self::Unknown => f.write_str("Foundation Models failed with an unknown error"),
            Self::Internal => f.write_str("internal error in the Foundation Models bridge"),
        }
    }
}

/// An error from Foundation Models or from the bindings.
///
/// [`kind`](Self::kind) says what went wrong. [`detail`](Self::detail) holds
/// the framework's or the bindings' diagnostic text, which `Display` leaves
/// out and `Debug` includes: the framework writes it, and the bindings cannot
/// promise that it never quotes the prompt or the transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    detail: Option<String>,
}

impl Error {
    pub(crate) fn new(kind: ErrorKind) -> Self {
        Self { kind, detail: None }
    }

    pub(crate) fn with_detail(kind: ErrorKind, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self {
            kind,
            detail: (!detail.is_empty()).then_some(detail),
        }
    }

    pub(crate) fn invalid_input(detail: &str) -> Self {
        Self::with_detail(ErrorKind::InvalidInput, detail)
    }

    /// What went wrong.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Diagnostic text from the framework or the bindings, if any.
    pub fn detail(&self) -> Option<&str> {
        self.detail.as_deref()
    }

    /// Whether the request was cancelled.
    pub fn is_cancelled(&self) -> bool {
        self.kind == ErrorKind::Cancelled
    }
}

impl From<ErrorKind> for Error {
    fn from(kind: ErrorKind) -> Self {
        Self::new(kind)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.kind, f)
    }
}

impl std::error::Error for Error {}

/// Result type alias for Foundation Models operations
pub type Result<T> = std::result::Result<T, Error>;
