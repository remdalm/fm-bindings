//! Integration tests for images, which need macOS 27 or iOS 27 with Apple
//! Intelligence enabled, and a build with SDK 27 or later. Elsewhere only the
//! refusal is tested.
//!
//! They have a file of their own because `cargo test` runs one file's tests
//! after another's: image requests that run beside text requests are slow, and
//! fail inside the framework more often (see `retrying`).

use fm_bindings::{ErrorKind, GenerationOptions, Image, LanguageModelSession, Result, StreamEvent};
use std::thread;
use std::time::Duration;

const RED: [u8; 3] = [0, 0, 255];
const GREEN: [u8; 3] = [0, 200, 0];
const BLUE: [u8; 3] = [255, 0, 0];

/// A 256 x 256 BMP file of one colour, given as blue, green, and red.
fn solid_bmp(bgr: [u8; 3]) -> Vec<u8> {
    const SIDE: u32 = 256;
    let pixels = SIDE * SIDE * 3;
    let mut bmp = b"BM".to_vec();
    // The file header, then a 40-byte BITMAPINFOHEADER: one plane, 24 bits.
    for field in [54 + pixels, 0, 54, 40, SIDE, SIDE, 1 | 24 << 16, 0, pixels] {
        bmp.extend(field.to_le_bytes());
    }
    bmp.extend([0; 16]);
    bmp.extend(bgr.repeat((SIDE * SIDE) as usize));
    bmp
}

/// A valid, black BMP file of 16,000 x 10,000 pixels, more than the bindings
/// accept. One bit a pixel keeps it at 20 MB.
fn oversized_bmp() -> Vec<u8> {
    const PIXEL_BYTES: u32 = 16_000 / 8 * 10_000;
    let mut bmp = b"BM".to_vec();
    // The file header, a BITMAPINFOHEADER, and a palette of black and white.
    for field in [
        62 + PIXEL_BYTES,
        0,
        62,
        40,
        16_000,
        10_000,
        1 | 1 << 16,
        0,
        PIXEL_BYTES,
        0,
        0,
        2,
        0,
        0,
        0x00ff_ffff,
    ] {
        bmp.extend(field.to_le_bytes());
    }
    bmp.resize(bmp.len() + PIXEL_BYTES as usize, 0);
    bmp
}

/// A 256 x 256 TIFF file whose stored pixels are `left` and `right`, given as
/// red, green, blue, and alpha, with the EXIF `orientation` a viewer has to
/// apply.
fn halves_tiff(orientation: u32, left: [u8; 4], right: [u8; 4]) -> Vec<u8> {
    const SIDE: u32 = 256;
    const SHORT: u32 = 3;
    const LONG: u32 = 4;
    let bits_at = 8 + 2 + 11 * 12 + 4;
    let pixels_at = bits_at + 8;
    let mut tiff = b"II*\0".to_vec();
    tiff.extend(8u32.to_le_bytes());
    tiff.extend(11u16.to_le_bytes());
    // Tag, type, count, and value: four 8-bit samples, no compression, RGB,
    // all rows in one strip, and a fourth sample that is plain alpha.
    for [tag, kind, count, value] in [
        [256, SHORT, 1, SIDE],
        [257, SHORT, 1, SIDE],
        [258, SHORT, 4, bits_at],
        [259, SHORT, 1, 1],
        [262, SHORT, 1, 2],
        [273, LONG, 1, pixels_at],
        [274, SHORT, 1, orientation],
        [277, SHORT, 1, 4],
        [278, SHORT, 1, SIDE],
        [279, LONG, 1, SIDE * SIDE * 4],
        [338, SHORT, 1, 2],
    ] {
        tiff.extend((tag as u16).to_le_bytes());
        tiff.extend((kind as u16).to_le_bytes());
        tiff.extend(count.to_le_bytes());
        tiff.extend(value.to_le_bytes());
    }
    tiff.extend([0; 4]);
    tiff.extend([8, 0].repeat(4));
    let half = SIDE as usize / 2;
    let row = [left.repeat(half), right.repeat(half)].concat();
    tiff.extend(row.repeat(SIDE as usize));
    tiff
}

/// Whether `answer` has `colour` as a word of its own, which "red" is not in
/// "colored".
fn names(answer: &str, colour: &str) -> bool {
    answer
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case(colour))
}

/// Whether `answer` names `colour` and no other colour of these tests.
fn names_only(answer: &str, colour: &str) -> bool {
    ["red", "green", "blue"]
        .iter()
        .all(|other| names(answer, other) == (*other == colour))
}

/// The result of `request`, which runs again, after a longer pause each time,
/// when the framework fails it with `ModelManagerError` 1001. That happens to
/// an image request now and then, even three times in a row, and clears on its
/// own; a request that always fails so still fails the test.
fn retrying<T>(request: impl Fn() -> Result<T>) -> Result<T> {
    const RETRIES: u64 = 5;
    for retry in 1..=RETRIES {
        match request() {
            Err(error)
                if error
                    .detail()
                    .is_some_and(|detail| detail.contains("ModelManagerError Code=1001")) =>
            {
                println!("ModelManagerError 1001, retry {retry} of {RETRIES}");
                thread::sleep(Duration::from_secs(retry));
            }
            result => return result,
        }
    }
    request()
}

const COLOUR_QUESTION: &str = "What colour fills this image? Answer in one word.";

/// The model's answer, in a session of its own, about the colour of `image`.
fn colour_of(image: &[u8]) -> Result<String> {
    let response = retrying(|| {
        LanguageModelSession::new()?
            .request(COLOUR_QUESTION)
            .images(&[Image::new(image)])
            .options(GenerationOptions::greedy())
            .respond()
    })?;
    println!("Image response: {} ({:?})", response.text, response.usage);
    Ok(response.text)
}

/// The error of a request with `images`, which must fail before it reaches
/// the model.
fn image_error(images: &[Image<'_>]) -> Result<fm_bindings::Error> {
    let session = LanguageModelSession::new()?;
    let error = session
        .request("Describe the images.")
        .images(images)
        .respond()
        .expect_err("the request must fail");
    assert!(!session.transcript_json()?.contains("Describe the images."));
    Ok(error)
}

#[test]
fn test_images_need_support() -> Result<()> {
    if fm_bindings::supports_images() {
        return Ok(());
    }
    let kind = image_error(&[Image::new(&solid_bmp(RED))])?.kind();
    assert!(
        matches!(
            kind,
            ErrorKind::UnsupportedOs | ErrorKind::UnsupportedCapability
        ),
        "{kind:?}"
    );
    Ok(())
}

// Each request has a colour and a session of its own, so no answer can come
// from an earlier one.
#[test]
fn test_every_kind_of_request_sees_its_image() -> Result<()> {
    if !fm_bindings::supports_images() {
        return Ok(());
    }
    let answer = colour_of(&solid_bmp(RED))?;
    assert!(names_only(&answer, "red"), "{answer}");

    let green = solid_bmp(GREEN);
    let (events, streamed) = retrying(|| {
        let mut events = String::new();
        let response = LanguageModelSession::new()?
            .request(COLOUR_QUESTION)
            .images(&[Image::new(&green)])
            .stream(|event| match event {
                StreamEvent::Append(text) => events.push_str(text),
                StreamEvent::Replace(text) => events = text.to_owned(),
            })?;
        Ok((events, response.text))
    })?;
    assert_eq!(events, streamed);
    assert!(names_only(&streamed, "green"), "{streamed}");

    let blue = solid_bmp(BLUE);
    let schema = r#"{"title":"Fill","type":"object",
        "properties":{"colour":{"type":"string"}},"required":["colour"],
        "additionalProperties":false,"x-order":["colour"]}"#;
    let guided = retrying(|| {
        LanguageModelSession::new()?
            .request(COLOUR_QUESTION)
            .images(&[Image::new(&blue)])
            .json_schema(schema)
            .options(GenerationOptions::greedy())
            .respond()
    })?
    .text;
    assert!(names_only(&guided, "blue"), "{guided}");
    Ok(())
}

#[test]
fn test_a_request_sees_all_its_images() -> Result<()> {
    if !fm_bindings::supports_images() {
        return Ok(());
    }
    let (red, blue) = (solid_bmp(RED), solid_bmp(BLUE));
    let answer = retrying(|| {
        LanguageModelSession::new()?
            .request("Name the colour of each of these two images.")
            .images(&[Image::new(&red), Image::new(&blue)])
            .options(GenerationOptions::greedy())
            .respond()
    })?
    .text;
    assert!(names(&answer, "red") && names(&answer, "blue"), "{answer}");
    Ok(())
}

// The same two images, both ways round: the answer has to follow the order.
#[test]
fn test_images_keep_their_order() -> Result<()> {
    if !fm_bindings::supports_images() {
        return Ok(());
    }
    let (red, blue) = (solid_bmp(RED), solid_bmp(BLUE));
    for (images, colour) in [([&red, &blue], "red"), ([&blue, &red], "blue")] {
        let answer = retrying(|| {
            LanguageModelSession::new()?
                .request("What colour is the first of these two images? Answer in one word.")
                .images(&images.map(|image| Image::new(image)))
                .options(GenerationOptions::greedy())
                .respond()
        })?
        .text;
        assert!(names_only(&answer, colour), "{colour} first: {answer}");
    }
    Ok(())
}

// The first answer never names the colour, so the restored session can only
// know it from the image in the transcript.
#[test]
fn test_a_restored_session_still_sees_the_image() -> Result<()> {
    if !fm_bindings::supports_images() {
        return Ok(());
    }
    let green = solid_bmp(GREEN);
    let (first, json) = retrying(|| {
        let session = LanguageModelSession::new()?;
        let response = session
            .request("Look at this image and reply only with OK.")
            .images(&[Image::new(&green)])
            .options(GenerationOptions::greedy())
            .respond()?;
        Ok((response.text, session.transcript_json()?))
    })?;
    assert!(!first.to_lowercase().contains("green"), "{first}");
    println!("Transcript with an image: {} bytes", json.len());
    let answer = retrying(|| {
        LanguageModelSession::from_transcript_json(&json)?
            .response("What colour filled the image? Answer in one word.")
    })?;
    assert!(names_only(&answer, "green"), "{answer}");
    Ok(())
}

// The two files differ only in their orientation, so both answers are right only
// if it is applied.
#[test]
fn test_the_orientation_of_a_file_is_applied() -> Result<()> {
    if !fm_bindings::supports_images() {
        return Ok(());
    }
    // 6 shows the stored left side at the top, and 8 the stored right side.
    for (orientation, colour) in [(6, "red"), (8, "blue")] {
        let image = halves_tiff(orientation, [255, 0, 0, 255], [0, 0, 255, 255]);
        let answer = retrying(|| {
            LanguageModelSession::new()?
                .request("What colour is the top half of this image? Answer in one word.")
                .images(&[Image::new(&image)])
                .options(GenerationOptions::greedy())
                .respond()
        })?
        .text;
        assert!(names_only(&answer, colour), "{orientation}: {answer}");
    }
    Ok(())
}

// The file holds a blue image, then a red one that it marks as primary. It was
// written with pillow-heif:
// `blue.save(path, save_all=True, append_images=[red], primary_index=1)`.
#[test]
fn test_a_heic_file_sends_its_primary_image() -> Result<()> {
    if !fm_bindings::supports_images() {
        return Ok(());
    }
    let answer = colour_of(include_bytes!("fixtures/blue_then_primary_red.heic"))?;
    assert!(names_only(&answer, "red"), "{answer}");
    Ok(())
}

// The model sees a transparent background as black, which hides dark text on
// it, unless the bridge draws the image on white.
#[test]
fn test_a_transparent_background_is_sent_as_white() -> Result<()> {
    if !fm_bindings::supports_images() {
        return Ok(());
    }
    let image = halves_tiff(1, [255, 0, 0, 255], [0, 0, 0, 0]);
    let answer = retrying(|| {
        LanguageModelSession::new()?
            .request("What colour is the right half of this image? Answer in one word.")
            .images(&[Image::new(&image)])
            .options(GenerationOptions::greedy())
            .respond()
    })?
    .text;
    assert!(names(&answer, "white"), "{answer}");
    Ok(())
}

#[test]
fn test_a_bad_image_is_invalid_input() -> Result<()> {
    if !fm_bindings::supports_images() {
        return Ok(());
    }
    let good = solid_bmp(RED);
    let oversized = oversized_bmp();
    for (bytes, detail) in [
        (&b""[..], "image 2: the image does not decode"),
        (b"not an image", "image 2: the image does not decode"),
        (
            &oversized,
            "image 2: the image has more than 150000000 pixels",
        ),
    ] {
        let error = image_error(&[Image::new(&good), Image::new(bytes)])?;
        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{error:?}");
        assert_eq!(error.detail(), Some(detail));
    }
    Ok(())
}

// `sips`, which every Mac has, writes the formats.
#[cfg(target_os = "macos")]
#[test]
fn test_common_image_formats_decode() -> Result<()> {
    if !fm_bindings::supports_images() {
        return Ok(());
    }
    let dir = std::env::temp_dir().join(format!("fm-bindings-images-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("red.bmp");
    std::fs::write(&source, solid_bmp(RED)).unwrap();
    let files = ["png", "jpeg", "heic", "tiff", "gif"].map(|format| {
        let file = dir.join(format!("red.{format}"));
        let output = std::process::Command::new("/usr/bin/sips")
            .args(["-s", "format", format])
            .arg(&source)
            .arg("--out")
            .arg(&file)
            .output()
            .unwrap();
        assert!(output.status.success(), "sips, {format}: {output:?}");
        (format, std::fs::read(&file).unwrap())
    });
    std::fs::remove_dir_all(&dir).unwrap();

    // Every format is tried, so a failure shows whether the others work.
    let mut failures = Vec::new();
    for (format, bytes) in &files {
        match colour_of(bytes) {
            Ok(answer) if names_only(&answer, "red") => {}
            Ok(answer) => failures.push(format!("{format}: answered {answer}")),
            Err(error) => failures.push(format!("{format}: {error:?}")),
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    Ok(())
}
