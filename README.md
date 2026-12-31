# Rust bindings for Apple's Foundation Models framework

> **⚠️ Beta Warning**: This crate is currently in beta. Future updates may contain breaking changes to the API.

## Overview
**Goal:** Offer a safe Rust interface to Apple's on-device Foundation Models so Rust applications can request blocking or streaming language model responses without leaving the Rust ecosystem.

**Architecture:** A Swift bridge (`swift/FoundationModelsFFI.swift`) is compiled at build time via `build.rs`, and the Rust `LanguageModelSession` wraps its callbacks through a zero-copy FFI layer with typed errors for availability, validation, and generation failures.

**Privacy:** every request runs on the device. The bridge uses only the on-device `SystemLanguageModel`, never Private Cloud Compute or another model.

## Platform Support

This crate supports:
- **macOS 26+** on a Mac with Apple silicon
- **iOS 26+** (device and simulator)

Both platforms need a device that supports Apple Intelligence, with Apple Intelligence enabled. The crate also builds for Intel targets (`x86_64-apple-darwin`, `x86_64-apple-ios`), but Apple Intelligence needs Apple silicon: there, `availability()` reports `UnavailableReason::DeviceNotEligible` and every session constructor fails with `ErrorKind::Unavailable`.

Some features depend on the SDK the crate is built with, which `build.rs` reads with `xcrun --show-sdk-version`, or from the SDK's `SDKSettings.json` when `xcrun` reports none (as for a Command Line Tools SDK named in `SDKROOT` while Xcode.app is selected):

| Feature | SDK | OS |
|---|---|---|
| Responses, streaming, options, schemas, guardrails, cancellation | 26.0 | 26.0 |
| `context_size()` | 26.4 | 26.0 |
| `prompt_token_count()`, `instructions_token_count()` | 26.4 | 26.4 |
| `Response::usage` (not for a streamed request), context sizes in `ExceededContextWindowSize`, the 27 error kinds (`Timeout`, `UnsupportedCapability`, ...) | 27.0 | 27.0 |
| Images (`Request::images`, `supports_images()`) | 27.0 | 27.0 |

The build script reads the SDK only when it runs. It reruns on its own when `SDKROOT` or `DEVELOPER_DIR` changes, or when an update of Xcode.app replaces the SDK version it built against. After a Command Line Tools update, or `xcode-select` to another Xcode, run `cargo clean -p fm-bindings`. A bridge built with an older SDK than the app links against keeps the older features: on a 27 OS, for example, the 27 error types then come back as `ErrorKind::Unknown`. The script reports the SDK and the features it found as a build warning, which Cargo shows for a path dependency, or with `cargo build -vv`.

## Quick Start

Here's a simple example to get started:

```rust
use fm_bindings::LanguageModelSession;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Create a session
    let session = LanguageModelSession::new()?;

    // Get a response
    let response = session.response("What is Rust?")?;
    println!("{}", response);

    Ok(())
}
```

For more examples, see the [examples](./examples) directory.

## Features

- **Blocking responses** - Get complete responses with `response()`
- **Streaming responses** - Real-time streaming with `stream_response()`, as `StreamEvent`s that always add up to the returned text
- **Generation options** - Greedy, top-k, or top-p sampling with a seed, temperature, and a response-token limit
- **Guided generation** - Output constrained to a JSON schema
- **Images** - Pictures sent with a prompt, on a 27 OS
- **Guardrails** - The default guardrails, or permissive content transformations for text output
- **Cancellation** - A `CancellationToken` cancels a request from any thread, before or during it; a request cancelled before it returns fails with `ErrorKind::Cancelled`
- **System instructions and history** - Configure model behavior and continue a conversation from typed history
- **Session persistence** - Save and restore conversation context
- **Typed errors** - `ErrorKind` names the failure: guardrail violation, refusal, exceeded context window, rate limit, and more
- **Model information** - Availability with its reason, context size, and token counts

## Usage Examples

### Basic Response
```rust
let session = LanguageModelSession::new()?;
let response = session.response("Explain Rust ownership")?;
println!("{}", response);
```

### With Instructions
```rust
let session = LanguageModelSession::with_instructions(
    "You are a helpful coding assistant."
)?;
let response = session.response("How do I handle errors in Rust?")?;
```

### Streaming Response
```rust
use fm_bindings::StreamEvent;
use std::io::{self, Write};

let session = LanguageModelSession::new()?;
let text = session.stream_response("Tell me a story", |event| match event {
    StreamEvent::Append(text) => {
        print!("{}", text);
        io::stdout().flush().unwrap();
    }
    // The model rewrote text it had already streamed: the whole text so far.
    StreamEvent::Replace(text) => print!("\n{}", text),
})?;
```

The callback runs on a framework thread while `stream_response` blocks. If it panics, the request is cancelled and the panic resumes on the calling thread.

### Options, a JSON Schema, and Cancellation
```rust
use fm_bindings::{CancellationToken, GenerationOptions};

let cancel = CancellationToken::new(); // clone it into another thread to cancel
let response = session
    .request("Is this reply polite? \"Thanks, happy to help!\"")
    .options(GenerationOptions::greedy())
    .json_schema(r#"{"title":"Verdict","type":"object",
        "properties":{"polite":{"type":"boolean"}},"required":["polite"],
        "additionalProperties":false,"x-order":["polite"]}"#)
    .cancellation(&cancel)
    .respond()?;
println!("{}", response.text); // {"polite": true}
```

The schema is the JSON form of the framework's `GenerationSchema` (what `JSONEncoder` writes for a `@Generable` type), which is stricter than JSON Schema:
- every object node, nested ones included, needs `title`, `"type": "object"`, `properties`, `required` (even when empty), `"additionalProperties": false`, and `"x-order"` (the names of all its properties, optional ones included, in generation order);
- the framework tells object types apart by their titles, so give each distinct object its own title;
- a nested type can go in `"$defs"`, referred to with `{"$ref": "#/$defs/Name"}`, with its key as its title.

Without these the framework may refuse the schema with `ErrorKind::InvalidSchema`, or generate the wrong shape. The response's text lists the keys of each object in no particular order, not in `x-order`, and the order can change from one run of the program to the next, even with greedy sampling: parse the text rather than compare it as a string. A schema that nests JSON objects and arrays more than 64 levels deep (each object node and its `properties` map count as one level each) is refused with `ErrorKind::InvalidSchema` before it reaches the framework.

A request whose token is cancelled before it returns fails with `ErrorKind::Cancelled`, whatever else happened. The framework takes a request it stopped or failed out of the session's transcript once it has stopped, which can take a moment after it stops responding; a cancelled call returns only once that is done (two seconds at most), so the session's next request can start right away. A request the framework had already completed keeps its prompt and whole response there even when the call reports `Cancelled`: start a new session, or restore one from a transcript saved before the request, to continue without them. A request also waits up to two seconds for the framework to stop responding to an earlier one.

`GenerationOptions::maximum_response_tokens` stops the response without saying so: a cut response looks complete.

### Images
```rust
use fm_bindings::Image;

if fm_bindings::supports_images() {
    let photo = std::fs::read("fridge.jpg")?;
    let response = session
        .request("List all food items in this photo.")
        .images(&[Image::new(&photo)])
        .respond()?;
    println!("{}", response.text);
}
```

`Image` takes the bytes of an image file (PNG, JPEG, HEIC, and the other formats the system reads). Before macOS 27 or iOS 27, or with a bridge built with an SDK before 27, the request fails with `ErrorKind::UnsupportedOs`; bytes that do not decode fail with `ErrorKind::InvalidInput`. Transparent parts are sent as white. The on-device model describes scenes and reads large text, and is unreliable for small or dense text: crop a page into several images, or use OCR. The session's transcript keeps the images, so `transcript_json()` contains your users' pictures and grows with them, and such a transcript needs a 27 OS to restore.

On macOS 27, a request with images now and then fails inside the framework, with `ErrorKind::Unknown` and `ModelManagerError Code=1001` in `Error::detail()`: be ready to send it again after a pause, more than once if needed. It happens more often while other sessions answer text requests, which can also make the request take many times longer.

### History and Guardrails
```rust
use fm_bindings::{Guardrails, HistoryEntry, SessionConfig};

let session = LanguageModelSession::with_config(&SessionConfig {
    instructions: Some("You are a helpful assistant.".into()),
    history: vec![
        HistoryEntry::Prompt("My name is Alice.".into()),
        HistoryEntry::Response("Nice to meet you, Alice!".into()),
    ],
    guardrails: Guardrails::PermissiveContentTransformations,
})?;
```

Apple applies the permissive guardrails to text output only: a request with a JSON schema keeps the default guardrails.

### Session Persistence
```rust
// Save session
let transcript = session.transcript_json()?;
std::fs::write("session.json", &transcript)?;

// Restore later
let saved = std::fs::read_to_string("session.json")?;
let session = LanguageModelSession::from_transcript_json(&saved)?;
```

For complete examples, see the [examples](./examples) directory:
- [`response.rs`](./examples/response.rs) - Blocking response generation
- [`stream_response.rs`](./examples/stream_response.rs) - Streaming responses
- [`transcript_persistence.rs`](./examples/transcript_persistence.rs) - Save/restore sessions
- [`guided_generation.rs`](./examples/guided_generation.rs) - Greedy, schema-guided generation with cancellation
- [`describe_image.rs`](./examples/describe_image.rs) - An image sent with a prompt

## Error Handling

`Error::kind()` returns an `ErrorKind` that says what failed. `Error::detail()` holds the framework's diagnostic text, which `Display` leaves out and `Debug` includes, because the bindings cannot promise that it never quotes the prompt.

The session constructors check the model's availability; a request on an existing session reports a model that went away as `ErrorKind::AssetsUnavailable` or `ErrorKind::Unknown`.

```rust
use fm_bindings::{ErrorKind, LanguageModelSession, UnavailableReason};

let session = match LanguageModelSession::new() {
    Ok(session) => session,
    Err(error) => {
        match error.kind() {
            ErrorKind::Unavailable(UnavailableReason::AppleIntelligenceNotEnabled) => {
                eprintln!("Enable Apple Intelligence in System Settings.");
            }
            _ => eprintln!("Error: {}", error),
        }
        return;
    }
};

match session.response("Hello") {
    Ok(response) => println!("{}", response),
    Err(error) => match error.kind() {
        ErrorKind::GuardrailViolation | ErrorKind::Refusal => {
            eprintln!("The model declined the request.");
        }
        ErrorKind::ExceededContextWindowSize { .. } => eprintln!("The conversation is too long."),
        _ => eprintln!("Error: {}", error),
    },
}
```

## Migrating from 0.1

- `Error` is a struct: match on `error.kind()` instead of its 0.1 variants. `ModelNotAvailable` is `ErrorKind::Unavailable(reason)`, which only the session constructors return.
- `stream_response` passes `StreamEvent`s instead of `&str`, requires a `Send` callback, and returns the whole text.
- `cancel_stream()` is gone: pass a `CancellationToken` with `request(prompt).cancellation(&token)`. A cancelled request returns `Err` with `ErrorKind::Cancelled` instead of `Ok`.

## Building

### macOS
On macOS, simply run:
```bash
cargo build
```

### iOS
To build for iOS, you need to specify the target:

```bash
# iOS device (ARM64)
cargo build --target aarch64-apple-ios

# iOS simulator (ARM64, for Apple Silicon Macs)
cargo build --target aarch64-apple-ios-sim

# iOS simulator (x86_64): builds, but Apple Intelligence is unavailable on an Intel Mac
cargo build --target x86_64-apple-ios
```

### Cross-compilation Notes
- This crate **must** be built on macOS as it requires the Swift compiler and Apple SDKs
- The build script automatically detects the target platform and configures the appropriate SDK
- iOS builds use a static Swift bridge archive (`.a`), built for `IPHONEOS_DEPLOYMENT_TARGET` (26.0 when unset; below 26.0 the build fails). Unset, rustc links iOS executables for its own default (10.0 for devices), so tests and examples that Cargo links for a device fail to link: set `IPHONEOS_DEPLOYMENT_TARGET=26.0` or higher, for example `IPHONEOS_DEPLOYMENT_TARGET=26.0 cargo test --target aarch64-apple-ios --no-run`. A static library that Xcode links into an app takes the app's deployment target
- macOS builds read `MACOSX_DEPLOYMENT_TARGET`: below 26.0 the build fails; at 26.0 or higher the crate links a static Swift bridge archive; unset, rustc builds for its own default deployment target, so the crate builds a `.dylib` bridge instead, to avoid an `@rpath` dependency on `libswift_Concurrency`. Set `MACOSX_DEPLOYMENT_TARGET=26.0` or higher to get the static archive

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or http://www.apache.org/licenses/LICENSE-2.0)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or http://opensource.org/licenses/MIT)

at your option.

## Legal
This project is independent and not affiliated with, endorsed by, or sponsored by Apple Inc.
Apple, macOS, iOS, Apple Intelligence, and Apple silicon are trademarks of Apple Inc., registered in the U.S. and other countries and regions. Use of these marks here is for identification only.
