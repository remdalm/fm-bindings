# Changelog

All notable changes to this project will be documented in this file.

## [0.3.0] - Unreleased

### Added

- **Images**: `Request::images` sends pictures with a prompt, from the bytes of image files (PNG, JPEG, HEIC, and the other formats the system reads), to `respond`, `stream`, and a request with a JSON schema; it needs SDK 27 and macOS 27 or iOS 27, which `supports_images()` reports. The session's transcript, and so `transcript_json()`, keeps the pictures

## [0.2.0] - 2026-12-30

### Added

- **Generation options**: `GenerationOptions` with greedy, top-k, or top-p `Sampling` (with an optional seed), temperature, and a response-token limit, through `session.request(prompt).options(..)`
- **Guided generation**: `Request::json_schema` constrains the output to a JSON schema (the JSON form of `GenerationSchema`) and returns the generated content as JSON, with its keys in no particular order
- **Guardrails**: `Guardrails::PermissiveContentTransformations` through `SessionConfig` or `from_transcript_json_with_guardrails`
- **Cancellation**: `CancellationToken` cancels requests from any thread; a cancel that arrives before the request starts is kept, and the request never reaches the model
- **Typed history**: `LanguageModelSession::with_config` builds the transcript from instructions and `HistoryEntry` turns, without hand-written transcript JSON; `HistoryEntry` is `#[non_exhaustive]`, so later versions can add kinds of turns
- **Model information**: `availability()` with an `UnavailableReason`, `context_size()` (26.4 SDK), and `prompt_token_count()` / `instructions_token_count()` (26.4 SDK and OS)
- **Usage**: `Response::usage` reports the input and output tokens of a request that does not stream, on a 27 OS with a bridge built with SDK 27; `Response` and `Usage` are `#[non_exhaustive]`, so later versions can add fields
- **SDK detection**: `build.rs` reads the SDK version from `xcrun`, or from the SDK's `SDKSettings.json` when `xcrun` reports none (honoring `SDKROOT` as rustc's link does) and compiles in the 26.4 and 27 APIs only when the SDK declares them; it reruns when an update of Xcode.app replaces that SDK version (after a Command Line Tools update, run `cargo clean -p fm-bindings`)
- **27 errors**: on a 27 OS, a bridge built with SDK 27 maps the 27 error types (`LanguageModelError`, `LanguageModelSession.Error`, `SystemLanguageModel.Error`, `GeneratedContent.ParsingError`) onto `ErrorKind`, adding `Timeout`, `UnsupportedCapability`, `UnsupportedTranscriptContent`, `TranscriptMutationWhileResponding`, and the sizes in `ExceededContextWindowSize`

### Changed

- **Breaking: errors**: `Error` is a struct with `kind()` (`ErrorKind`) and `detail()`; `Display` leaves the framework's diagnostic text out
- **Breaking: streaming**: `stream_response` passes `StreamEvent::Append` or `StreamEvent::Replace`, requires a `Send` callback, and returns the whole text; the events always add up to it
- **Breaking: cancellation**: `cancel_stream()` is removed; a request whose token is cancelled before it returns fails with `ErrorKind::Cancelled`, whatever else happened, instead of returning `Ok` with partial text
- **Panics**: a panic in the streaming callback cancels the request and resumes on the calling thread, instead of aborting at the FFI boundary
- **Transcripts**: `from_transcript_json` reports `ErrorKind::InvalidTranscript` with the decoder's description, and `transcript_json` reports an encoding failure instead of returning `[]`
- **Privacy**: the bridge pins every session to the on-device `SystemLanguageModel`

### Fixed

- **Streaming deltas**: deltas were cut by `Character` count, which dropped text when a combining scalar or an emoji modifier extended the last character; they are now cut by UTF-8 bytes, and a trailing replacement character is held back until the next snapshot
- **Lost cancellation**: a cancel that arrived before the Swift task was registered had no effect
- **Request after a cancel**: the framework removes a request it stopped from the transcript a moment after it stops responding, and a request sent in between failed with `UnsupportedTranscriptContent`; a cancelled call now returns once the stopped request is gone, at most two seconds later
- **Concurrent requests**: a request on a session that is answering another one no longer fails at once: it waits up to two seconds for that request to return, and up to two more for the framework to finish stopping it, then fails with `ErrorKind::ConcurrentRequests`
- **Build script**: setting or unsetting `DOCS_RS` now reruns it, so a normal build after a `DOCS_RS` one links the Swift bridge again
- **iOS executables**: without `IPHONEOS_DEPLOYMENT_TARGET`, rustc links iOS executables for iOS 10.0 (devices) while the bridge is built for 26.0, and a test or example failed to link with an undefined `___chkstk_darwin`; `build.rs` now asks rustc for its deployment target and says to set `IPHONEOS_DEPLOYMENT_TARGET=26.0`

## [0.1.5] - 2026-04-28

### Changed

- **macOS Swift bridge**: Use a static Swift bridge archive when the Rust deployment target is 26.0 or higher
- **Swift concurrency linking**: Link static macOS builds against a uniquely named Swift concurrency stub to avoid downstream `@rpath` requirements
- **Build fallback**: Keep macOS deployment targets below 26.0 on the dylib bridge and emit a build warning explaining how to enable the static bridge

## [0.1.4] - 2026-01-30

### Changed

- **Build checks**: Fail fast on unsupported targets and require macOS/iOS deployment targets >= 26.0
- **Swift compilation**: Resolve SDK paths via `xcrun`, pass explicit `-sdk`/`-target`, and archive iOS objects with `libtool`
- **Linking**: Link directives now come from `build.rs` instead of a static `#[link]` attribute

## [0.1.3] - 2025-12-03

### Added

- **Session persistence**: Save and restore sessions with `transcript_json()` and `from_transcript_json()`
- **Instructions support**: Create sessions with system prompts using `with_instructions()`
- **Thread safety**: `LanguageModelSession` now implements `Send + Sync`

### Changed

- **Session state**: Sessions now maintain conversation history and can be persisted
- **Response methods**: `response()` and `stream_response()` now update the session transcript
