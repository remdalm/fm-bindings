//! Integration tests for fm-bindings
//!
//! # Platform Requirements
//!
//! These tests require:
//! - macOS 26+ or iOS 26+
//! - Apple Intelligence enabled
//! - Must be run on an Apple platform (will not compile on Linux/Windows)
//!
//! # Running the tests
//!
//! On macOS:
//! ```sh
//! cargo test
//! ```
//!
//! On iOS (requires a device or simulator):
//! ```sh
//! cargo test --target aarch64-apple-ios-sim
//! ```

use fm_bindings::{
    Availability, CancellationToken, ErrorKind, GenerationOptions, Guardrails, HistoryEntry,
    LanguageModelSession, Result, Sampling, SessionConfig, StreamEvent,
};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const LONG_PROMPT: &str = "Write a very long essay about the history of computing.";

#[test]
fn test_model_is_available() {
    assert_eq!(fm_bindings::availability(), Availability::Available);
}

#[test]
fn test_session_without_instructions() -> Result<()> {
    let session = LanguageModelSession::new()?;
    let response = session.response("What is 2+2?")?;
    println!("Response: {}", response);
    assert!(!response.is_empty(), "Response should not be empty");
    Ok(())
}

#[test]
fn test_session_with_instructions() -> Result<()> {
    let session = LanguageModelSession::with_instructions(
        "You are a helpful math tutor. Always explain your reasoning step by step.",
    )?;
    let response = session.response("What is 15% of 80?")?;
    assert!(!response.is_empty(), "Response should not be empty");
    Ok(())
}

#[test]
fn test_multi_turn_conversation() -> Result<()> {
    let session = LanguageModelSession::with_instructions(
        "You are a helpful assistant. Remember context from previous messages.",
    )?;
    let response1 = session.response("My name is Alice.")?;
    assert!(!response1.is_empty());
    let response2 = session.response("What is my name?")?;
    println!("Turn 2 response: {}", response2);
    assert!(response2.contains("Alice"));
    Ok(())
}

#[test]
fn test_session_from_history() -> Result<()> {
    let session = LanguageModelSession::with_config(&SessionConfig {
        instructions: Some("You are a helpful assistant.".into()),
        history: vec![
            HistoryEntry::Prompt("My favourite colour is teal.".into()),
            HistoryEntry::Response("Teal is a lovely colour!".into()),
        ],
        guardrails: Guardrails::Default,
    })?;

    let json = session.transcript_json()?;
    assert!(json.contains("My favourite colour is teal."));
    assert!(json.contains("Teal is a lovely colour!"));

    let response = session.response("What is my favourite colour? Answer in one word.")?;
    println!("History response: {}", response);
    assert!(response.to_lowercase().contains("teal"));
    Ok(())
}

#[test]
fn test_transcript_persistence() -> Result<()> {
    let session1 = LanguageModelSession::with_instructions("You are a helpful assistant.")?;
    let _ = session1.response("Remember the number 42.")?;

    let transcript_json = session1.transcript_json()?;
    assert!(
        !transcript_json.is_empty(),
        "Transcript should not be empty"
    );

    let session2 = LanguageModelSession::from_transcript_json(&transcript_json)?;
    let response = session2.response("What number did I ask you to remember?")?;
    println!("Restored session response: {}", response);
    assert!(response.contains("42"));
    Ok(())
}

#[test]
fn test_invalid_transcript_reports_the_decoder_error() {
    let error = LanguageModelSession::from_transcript_json("{\"not\": \"a transcript\"}")
        .expect_err("an invalid transcript must not create a session");
    assert_eq!(error.kind(), ErrorKind::InvalidTranscript);
    assert!(
        error.detail().is_some(),
        "the decoder's description is kept"
    );
}

#[test]
fn test_streaming_events_add_up_to_the_response() -> Result<()> {
    let session = LanguageModelSession::new()?;
    let mut rebuilt = String::new();
    let mut events = 0;

    let text = session.stream_response("Count from 1 to 5", |event| {
        events += 1;
        event.apply_to(&mut rebuilt);
    })?;

    println!("Events: {}, text: {}", events, text);
    assert!(events > 0, "Should have received at least one event");
    assert!(!text.is_empty());
    assert_eq!(rebuilt, text, "the events must add up to the returned text");
    Ok(())
}

#[test]
fn test_streaming_non_latin_text_is_not_garbled() -> Result<()> {
    // Japanese: Apple Intelligence supports it on every OS the crate supports,
    // and every character is a 3-byte UTF-8 sequence.
    let session = LanguageModelSession::new()?;
    let mut rebuilt = String::new();
    let text = session.stream_response(
        "日本の首都はどこですか？日本語で答えてください。",
        |event| event.apply_to(&mut rebuilt),
    )?;
    assert_eq!(rebuilt, text);
    assert!(
        !text.contains('\u{FFFD}'),
        "no replacement characters: {text}"
    );
    Ok(())
}

#[test]
fn test_cancel_from_the_streaming_callback() -> Result<()> {
    let session = LanguageModelSession::with_instructions("Write very long, detailed responses.")?;
    let cancel = CancellationToken::new();
    let callback_cancel = cancel.clone();
    let mut events = 0;

    let result =
        session
            .request(LONG_PROMPT)
            .cancellation(&cancel)
            .stream(|_event: StreamEvent<'_>| {
                events += 1;
                if events == 3 {
                    callback_cancel.cancel();
                }
            });

    let error = result.expect_err("a cancelled stream must fail");
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    assert!(cancel.is_cancelled());
    // The cancel reached the running request: the bridge checks it before it
    // delivers each snapshot, and the third callback set it.
    assert_eq!(events, 3, "no event may follow the cancel");
    // The call returned once the framework had taken the stopped request out
    // of the transcript.
    assert!(
        !session.transcript_json()?.contains(LONG_PROMPT),
        "the cancelled turn must be gone when the call returns"
    );

    // The session accepts a new request straight after a cancelled one.
    let response = session.response("Say hello.")?;
    assert!(!response.is_empty());
    Ok(())
}

#[test]
fn test_cancel_from_another_thread() -> Result<()> {
    let session = Arc::new(LanguageModelSession::with_instructions(
        "Write very long, detailed responses.",
    )?);
    let cancel = CancellationToken::new();
    let events = Arc::new(Mutex::new(0usize));

    let stream_session = Arc::clone(&session);
    let stream_cancel = cancel.clone();
    let stream_events = Arc::clone(&events);
    let stream = thread::spawn(move || {
        stream_session
            .request(LONG_PROMPT)
            .cancellation(&stream_cancel)
            .stream(move |_event| *stream_events.lock().unwrap() += 1)
    });

    for _ in 0..100 {
        if *events.lock().unwrap() >= 3 {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    cancel.cancel();
    let events_at_cancel = *events.lock().unwrap();

    let error = stream
        .join()
        .unwrap()
        .expect_err("a cancelled stream must fail");
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    // The cancel reached the running request: only a snapshot that passed the
    // bridge's check just before the cancel may still arrive.
    let events_after = *events.lock().unwrap();
    assert!(
        events_after <= events_at_cancel + 1,
        "{events_after} events after the cancel at {events_at_cancel}"
    );
    assert!(
        !session.transcript_json()?.contains(LONG_PROMPT),
        "the cancelled turn must be gone when the call returns"
    );
    Ok(())
}

#[test]
fn test_cancel_a_blocking_request() -> Result<()> {
    let session = Arc::new(LanguageModelSession::with_instructions(
        "Write very long, detailed responses.",
    )?);
    let cancel = CancellationToken::new();

    let request_session = Arc::clone(&session);
    let request_cancel = cancel.clone();
    let request = thread::spawn(move || {
        request_session
            .request(LONG_PROMPT)
            .cancellation(&request_cancel)
            .respond()
    });
    thread::sleep(Duration::from_secs(1));
    cancel.cancel();

    let error = request
        .join()
        .unwrap()
        .expect_err("a cancelled request must fail");
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    assert!(
        !session.transcript_json()?.contains(LONG_PROMPT),
        "the cancelled turn must be gone when the call returns"
    );

    // The session accepts a new request straight after a cancelled one.
    let response = session.response("Say hello.")?;
    assert!(!response.is_empty());
    Ok(())
}

#[test]
fn test_a_cancelled_token_starts_nothing() -> Result<()> {
    let session = LanguageModelSession::new()?;
    let cancel = CancellationToken::new();
    cancel.cancel();
    let mut events = 0;

    let error = session
        .request("Say hello.")
        .cancellation(&cancel)
        .stream(|_event| events += 1)
        .expect_err("a cancelled token must refuse the request");
    assert_eq!(error.kind(), ErrorKind::Cancelled);
    assert_eq!(events, 0);

    let json = session.transcript_json()?;
    assert!(
        !json.contains("Say hello."),
        "the prompt never reached the session"
    );
    Ok(())
}

#[test]
fn test_a_panicking_callback_resumes_on_the_caller() -> Result<()> {
    let session = LanguageModelSession::new()?;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        session.stream_response(LONG_PROMPT, |_event| panic!("callback panic"))
    }));
    let payload = result.expect_err("the callback's panic must reach the caller");
    assert_eq!(payload.downcast_ref::<&str>(), Some(&"callback panic"));

    // The session accepts a new request after the cancelled one.
    let response = session.response("Say hello.")?;
    assert!(!response.is_empty());
    Ok(())
}

#[test]
fn test_a_second_request_waits_for_the_first() -> Result<()> {
    let session = Arc::new(LanguageModelSession::new()?);
    let first_session = Arc::clone(&session);
    let first = thread::spawn(move || first_session.response("Say hi in one word."));
    thread::sleep(Duration::from_millis(100));

    let started = Instant::now();
    let second = session.response("Say bye in one word.");
    let waited = started.elapsed();
    assert!(first.join().unwrap().is_ok());
    match second {
        Ok(text) => assert!(!text.is_empty()),
        // Only when the first request took longer than the two seconds a
        // request waits for it.
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::ConcurrentRequests);
            assert!(waited >= Duration::from_millis(1900), "{waited:?}");
        }
    }
    Ok(())
}

#[test]
fn test_a_second_request_gives_up_after_two_seconds() -> Result<()> {
    let session = Arc::new(LanguageModelSession::new()?);
    let cancel = CancellationToken::new();
    let first_session = Arc::clone(&session);
    let first_cancel = cancel.clone();
    let first = thread::spawn(move || {
        first_session
            .request(LONG_PROMPT)
            .cancellation(&first_cancel)
            .respond()
    });
    thread::sleep(Duration::from_millis(300));

    let started = Instant::now();
    let error = session
        .response("Say bye.")
        .expect_err("the first request should still be running");
    let waited = started.elapsed();
    assert_eq!(error.kind(), ErrorKind::ConcurrentRequests);
    assert!(waited >= Duration::from_millis(1900), "{waited:?}");

    cancel.cancel();
    if let Err(error) = first.join().unwrap() {
        assert_eq!(error.kind(), ErrorKind::Cancelled);
    }
    Ok(())
}

#[test]
fn test_greedy_sampling_is_deterministic() -> Result<()> {
    let options = GenerationOptions {
        maximum_response_tokens: Some(60),
        ..GenerationOptions::greedy()
    };
    let prompt = "Name three primary colours.";
    let first = LanguageModelSession::new()?
        .request(prompt)
        .options(options)
        .respond()?;
    let second = LanguageModelSession::new()?
        .request(prompt)
        .options(options)
        .respond()?;
    assert_eq!(first.text, second.text);
    Ok(())
}

#[test]
fn test_seeded_top_k_sampling_responds() -> Result<()> {
    let response = LanguageModelSession::new()?
        .request("Suggest a name for a cat.")
        .options(GenerationOptions {
            sampling: Some(Sampling::TopK {
                k: 20,
                seed: Some(42),
            }),
            temperature: Some(0.8),
            maximum_response_tokens: Some(40),
        })
        .respond()?;
    assert!(!response.text.is_empty());
    Ok(())
}

#[test]
fn test_json_schema_guides_the_output() -> Result<()> {
    let schema = r#"{
        "title": "Answer",
        "type": "object",
        "properties": { "sum": { "type": "integer" } },
        "required": ["sum"],
        "additionalProperties": false,
        "x-order": ["sum"]
    }"#;
    let response = LanguageModelSession::new()?
        .request("What is 2 + 3?")
        .options(GenerationOptions::greedy())
        .json_schema(schema)
        .respond()?;
    println!("Guided JSON: {}", response.text);
    let compact: String = response.text.split_whitespace().collect();
    assert!(compact.starts_with('{'), "{}", response.text);
    assert!(compact.contains("\"sum\":5"), "{}", response.text);
    Ok(())
}

#[test]
fn test_invalid_json_schema_is_reported() -> Result<()> {
    let error = LanguageModelSession::new()?
        .request("Hello")
        .json_schema("not a schema")
        .respond()
        .expect_err("an invalid schema must fail");
    assert_eq!(error.kind(), ErrorKind::InvalidSchema);
    Ok(())
}

#[test]
fn test_a_schema_cannot_stream() -> Result<()> {
    let error = LanguageModelSession::new()?
        .request("Hello")
        .json_schema("{}")
        .stream(|_event| {})
        .expect_err("a schema request must not stream");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    Ok(())
}

#[test]
fn test_permissive_guardrails_create_a_session() -> Result<()> {
    let session = LanguageModelSession::with_config(&SessionConfig {
        guardrails: Guardrails::PermissiveContentTransformations,
        ..SessionConfig::default()
    })?;
    let response = session.response("Summarize: the cat sat on the mat.")?;
    assert!(!response.is_empty());
    Ok(())
}

#[test]
fn test_context_size_and_token_counts() {
    // Both need the 26.4 SDK; token counting also needs macOS 26.4 or iOS 26.4.
    if let Some(size) = fm_bindings::context_size() {
        assert!(size > 0);
        match fm_bindings::prompt_token_count("Hello, world!") {
            Ok(count) => assert!(count > 0 && count < size),
            Err(error) => assert_eq!(error.kind(), ErrorKind::UnsupportedOs),
        }
        match fm_bindings::instructions_token_count("You are a helpful assistant.") {
            Ok(count) => assert!(count > 0 && count < size),
            Err(error) => assert_eq!(error.kind(), ErrorKind::UnsupportedOs),
        }
    }
}

#[test]
fn test_empty_prompt_error() -> Result<()> {
    let session = LanguageModelSession::new()?;

    let error = session.response("").expect_err("an empty prompt must fail");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);

    let error = session
        .stream_response("", |_| {})
        .expect_err("an empty prompt must fail");
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    Ok(())
}

#[test]
fn test_transcript_json_format() -> Result<()> {
    let session = LanguageModelSession::with_instructions("Test instructions")?;
    let _ = session.response("Hello")?;

    let json = session.transcript_json()?;
    assert!(
        json.starts_with('[') || json.starts_with('{'),
        "Transcript should be valid JSON"
    );
    assert!(json.contains("Hello"));
    println!("JSON: {}", json);
    Ok(())
}
