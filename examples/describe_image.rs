// Example: Send an image with a prompt
//
// Run it on an image file:
//     cargo run --example describe_image -- photo.jpg

use fm_bindings::{Image, LanguageModelSession};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("usage: describe_image <image file>")?;

    // Images need macOS 27 or iOS 27, and a build with SDK 27 or later.
    if !fm_bindings::supports_images() {
        eprintln!("This system does not take images.");
        return Ok(());
    }

    let bytes =
        std::fs::read(&path).map_err(|error| format!("{}: {error}", path.to_string_lossy()))?;
    let response = LanguageModelSession::new()?
        .request("Describe this image in one sentence.")
        .images(&[Image::new(&bytes)])
        .respond()?;
    println!("{}", response.text);
    if let Some(usage) = response.usage {
        println!("({} input tokens)", usage.input_tokens);
    }
    Ok(())
}
