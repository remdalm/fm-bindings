//! # Foundation Models Bindings for Rust
//!
//! Rust bindings for Apple's [Foundation Models framework](https://developer.apple.com/documentation/foundationmodels),
//! providing access to the on-device large language model (LLM) that powers
//! Apple Intelligence. Every request runs on the device: the bindings use only
//! the on-device `SystemLanguageModel`, never Private Cloud Compute.
//!
//! ## Requirements
//!
//! - macOS 26+ or iOS 26+, on a device that supports Apple Intelligence (a
//!   Mac with Apple silicon)
//! - Apple Intelligence enabled in System Settings
//! - The context size needs a build with the 26.4 SDK or later; token counting
//!   also needs macOS 26.4 or iOS 26.4. Token usage (of a request that does
//!   not stream), images, and the error details of the 27 framework need a
//!   build with SDK 27 or later, running on a 27 OS
//! - The build script reads the SDK only when it runs: after switching or
//!   updating Xcode, run `cargo clean -p fm-bindings`
//!
//! ## Features
//!
//! - **Blocking and streaming responses**: [`LanguageModelSession::response`]
//!   and [`LanguageModelSession::stream_response`]
//! - **Generation options**: greedy, top-k, or top-p sampling with a seed,
//!   temperature, and a response-token limit ([`GenerationOptions`])
//! - **Guided generation**: output constrained to a JSON schema
//!   ([`Request::json_schema`])
//! - **Images**: pictures sent with a prompt ([`Request::images`]), on a 27 OS
//!   with a build with SDK 27 or later ([`supports_images`])
//! - **Guardrails**: the default ones, or the permissive content
//!   transformations for text output ([`Guardrails`])
//! - **Cancellation**: from any thread, before or during a request
//!   ([`CancellationToken`])
//! - **Sessions**: instructions, typed history, and transcript persistence
//! - **Typed errors**: [`ErrorKind`] says what failed, for example a
//!   guardrail violation, a refusal, or an exceeded context window
//! - **Model information**: [`availability`] with its reason, [`context_size`],
//!   and token counts
//!
//! ## Examples
//!
//! ### Basic Usage
//!
//! ```no_run
//! use fm_bindings::LanguageModelSession;
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let session = LanguageModelSession::new()?;
//!     let response = session.response("What is Rust?")?;
//!     println!("{}", response);
//!     Ok(())
//! }
//! ```
//!
//! ### Streaming Response
//!
//! ```no_run
//! use fm_bindings::{LanguageModelSession, StreamEvent};
//! use std::io::{self, Write};
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let session = LanguageModelSession::new()?;
//!
//!     session.stream_response("Tell me a story", |event| match event {
//!         StreamEvent::Append(text) => {
//!             print!("{text}");
//!             let _ = io::stdout().flush();
//!         }
//!         StreamEvent::Replace(text) => print!("\n[rewritten] {text}"),
//!     })?;
//!
//!     println!();
//!     Ok(())
//! }
//! ```
//!
//! ### Options, a JSON Schema, and Cancellation
//!
//! ```no_run
//! use fm_bindings::{CancellationToken, GenerationOptions, LanguageModelSession};
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let session = LanguageModelSession::with_instructions("Classify the sentiment.")?;
//!     let cancel = CancellationToken::new();
//!     // Another thread may call `cancel.cancel()` at any time.
//!     let response = session
//!         .request("I love this!")
//!         .options(GenerationOptions::greedy())
//!         .json_schema(
//!             r#"{"title":"Sentiment","type":"object",
//!                 "properties":{"positive":{"type":"boolean"}},
//!                 "required":["positive"],"additionalProperties":false,
//!                 "x-order":["positive"]}"#,
//!         )
//!         .cancellation(&cancel)
//!         .respond()?;
//!     println!("{}", response.text); // {"positive": true}
//!     Ok(())
//! }
//! ```
//!
//! ### Persisting Sessions
//!
//! ```no_run
//! use fm_bindings::LanguageModelSession;
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let session = LanguageModelSession::with_instructions("You are a travel guide.")?;
//!     let _ = session.response("Tell me about Paris")?;
//!
//!     let transcript = session.transcript_json()?;
//!     std::fs::write("session.json", &transcript)?;
//!
//!     let saved = std::fs::read_to_string("session.json")?;
//!     let restored = LanguageModelSession::from_transcript_json(&saved)?;
//!     let response = restored.response("Any restaurant recommendations?")?;
//!     println!("{}", response);
//!     Ok(())
//! }
//! ```
//!
//! ### Error Handling
//!
//! ```no_run
//! use fm_bindings::{ErrorKind, LanguageModelSession};
//!
//! fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let session = match LanguageModelSession::new() {
//!         Ok(session) => session,
//!         Err(error) if matches!(error.kind(), ErrorKind::Unavailable(_)) => {
//!             eprintln!("{error}");
//!             return Ok(());
//!         }
//!         Err(error) => return Err(error.into()),
//!     };
//!
//!     match session.response("Hello") {
//!         Ok(response) => println!("{response}"),
//!         Err(error) if error.kind() == ErrorKind::GuardrailViolation => {
//!             eprintln!("The guardrails flagged the request.");
//!         }
//!         Err(error) => return Err(error.into()),
//!     }
//!     Ok(())
//! }
//! ```

// Internal modules
mod call;
mod error;
mod ffi;
mod image;
mod model;
mod options;
mod session;

// Public API exports
pub use call::{CancellationToken, StreamEvent};
pub use error::{Error, ErrorKind, Result, UnavailableReason};
pub use image::Image;
pub use model::{
    Availability, availability, context_size, instructions_token_count, prompt_token_count,
    supports_images,
};
pub use options::{GenerationOptions, Guardrails, Sampling};
pub use session::{HistoryEntry, LanguageModelSession, Request, Response, SessionConfig, Usage};
