// Example: Greedy, schema-guided generation with cancellation
//
// This example asks the model for a verdict that follows a JSON schema, with
// greedy sampling so the same input gives the same verdict, and shows the
// model's availability, context window, and the prompt's token count. The
// model generates the fields in the schema's "x-order", but the JSON lists
// them in no particular order, which can change from one run to the next.
//
// Usage: cargo run --example guided_generation

use fm_bindings::{
    Availability, CancellationToken, ErrorKind, GenerationOptions, LanguageModelSession,
};

const VERDICT_SCHEMA: &str = r#"{
  "title": "Verdict",
  "type": "object",
  "properties": {
    "polite": { "type": "boolean", "description": "Whether the reply is polite" },
    "reason": { "type": "string", "description": "One short sentence" }
  },
  "required": ["polite", "reason"],
  "additionalProperties": false,
  "x-order": ["polite", "reason"]
}"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== Foundation Models - Guided Generation Example ===\n");

    match fm_bindings::availability() {
        Availability::Available => println!("Model: available"),
        Availability::Unavailable(reason) => {
            println!("Model: unavailable ({reason})");
            return Ok(());
        }
    }
    match fm_bindings::context_size() {
        Some(size) => println!("Context window: {size} tokens"),
        None => println!("Context window: unknown (needs the 26.4 SDK)"),
    }

    let reply = "Thanks for asking! Happy to help with that.";
    let prompt = format!("Is this reply polite?\n\n{reply}");
    match fm_bindings::prompt_token_count(&prompt) {
        Ok(count) => println!("Prompt: {count} tokens"),
        Err(error) if error.kind() == ErrorKind::UnsupportedOs => {
            println!("Prompt: token counting needs the 26.4 SDK and macOS 26.4 or iOS 26.4")
        }
        Err(error) => return Err(error.into()),
    }

    let session = LanguageModelSession::with_instructions(
        "You judge whether a reply is polite. Answer only with the requested fields.",
    )?;

    // Another thread may cancel the request at any time with `cancel.cancel()`.
    let cancel = CancellationToken::new();
    let response = session
        .request(&prompt)
        .options(GenerationOptions {
            maximum_response_tokens: Some(200),
            ..GenerationOptions::greedy()
        })
        .json_schema(VERDICT_SCHEMA)
        .cancellation(&cancel)
        .respond()?;

    println!("\nVerdict JSON: {}", response.text);
    if let Some(usage) = response.usage {
        println!(
            "Usage: {} input tokens, {} output tokens",
            usage.input_tokens, usage.output_tokens
        );
    }
    Ok(())
}
