// Example: Streaming response generation
//
// This example demonstrates using the `stream_response()` method to get
// real-time incremental updates from the Foundation Model. This provides
// a much better user experience with immediate feedback.
//
// Usage: cargo run --example stream_response

use fm_bindings::{LanguageModelSession, StreamEvent};
use std::io::{self, Write};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== Foundation Models - Streaming Response Example ===\n");

    // Create a new session with instructions
    println!("Creating session...");
    let session = LanguageModelSession::with_instructions(
        "You are a creative storyteller. Write engaging, vivid narratives.",
    )?;
    println!("Session created!\n");

    // Define the prompt
    let prompt = "Tell me a short story about a robot learning to paint.";
    println!("Prompt: \"{}\"\n", prompt);
    println!("Streaming response:\n");
    println!("---");

    // Stream the response event by event. The callback runs on a framework
    // thread while `stream_response` blocks, and returns the whole text.
    session.stream_response(prompt, |event| match event {
        // New text that follows what was printed so far
        StreamEvent::Append(text) => {
            print!("{}", text);
            io::stdout().flush().unwrap();
        }
        // The model rewrote text it had already streamed: this is the whole
        // text so far
        StreamEvent::Replace(text) => {
            print!("\n[rewritten]\n{}", text);
            io::stdout().flush().unwrap();
        }
    })?;

    // Print completion message
    println!("\n---");
    println!("\n=== Stream Complete ===");

    Ok(())
}
