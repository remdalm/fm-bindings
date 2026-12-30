// build.rs
// Compiles the Swift bridge and tells cargo how to link it.
// Supports both macOS and iOS targets.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const DEFAULT_MACOS_RUST_DEPLOYMENT_TARGET: &str = "11.0";

fn parse_major_version(version: &str) -> Option<u32> {
    let major = version.trim().split('.').next()?;
    major.parse().ok()
}

/// The SDK the bridge builds against: `SDKROOT` when it names an SDK for the
/// target's platform, as rustc's own link does, so the bridge and the final
/// link use the same SDK; otherwise the SDK `xcrun --sdk <sdk_name>` picks.
///
/// rustc checks only that the path lies in no other platform's directory. A
/// Command Line Tools SDK such as `/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk`
/// lies in none, so an iOS SDK must also be named for its platform
/// (`iPhoneOS26.0.sdk`, `iPhoneSimulator.sdk`).
fn sdk_selector(sdk_name: &str) -> String {
    if let Ok(root) = env::var("SDKROOT") {
        let other_platforms: &[&str] = match sdk_name {
            "iphoneos" => &["iPhoneSimulator.platform", "MacOSX.platform"],
            "iphonesimulator" => &["iPhoneOS.platform", "MacOSX.platform"],
            _ => &[
                "iPhoneOS.platform",
                "iPhoneSimulator.platform",
                "AppleTVOS.platform",
                "AppleTVSimulator.platform",
                "WatchOS.platform",
                "WatchSimulator.platform",
                "XROS.platform",
                "XRSimulator.platform",
            ],
        };
        let path = Path::new(&root);
        let named_for_platform = sdk_name == "macosx"
            || path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.to_ascii_lowercase().starts_with(sdk_name));
        if path.is_absolute()
            && named_for_platform
            && path != Path::new("/")
            && path.exists()
            && !other_platforms
                .iter()
                .any(|platform| root.contains(platform))
        {
            return root;
        }
    }
    sdk_name.to_string()
}

/// What `xcrun --sdk <selector> <query>` prints, trimmed.
fn xcrun_sdk_query(selector: &str, query: &str) -> Option<String> {
    let output = Command::new("xcrun")
        .args(["--sdk", selector, query])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// The `SDKSettings.json` of the versioned SDK beside `sdk_path`, for example
/// `MacOSX26.5.sdk` beside `MacOSX.sdk`, named by `major.minor` or by the
/// version text `xcrun` printed. An update of Xcode.app that changes the SDK
/// version removes it, which makes Cargo rerun this script. A Command Line
/// Tools update keeps the previous major's SDK, so it does not.
fn versioned_sdk_settings(
    sdk_path: &str,
    version: (u32, u32),
    version_text: &str,
) -> Option<PathBuf> {
    let path = Path::new(sdk_path);
    let name = path.file_name()?.to_str()?.strip_suffix(".sdk")?;
    let platform = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let sdks = path.parent()?;
    [
        format!("{}.{}", version.0, version.1),
        version_text.to_string(),
    ]
    .iter()
    .map(|version| {
        sdks.join(format!("{platform}{version}.sdk"))
            .join("SDKSettings.json")
    })
    .find(|settings| settings.exists())
}

/// The `Version` in the `SDKSettings.json` of the SDK at `sdk_path`. `xcrun`
/// reports no version for an SDK outside the active developer directory, such
/// as a Command Line Tools SDK named in `SDKROOT` while Xcode.app is selected.
fn sdk_settings_version(sdk_path: &str) -> Option<String> {
    let json = fs::read_to_string(Path::new(sdk_path).join("SDKSettings.json")).ok()?;
    top_level_string(&json, "Version")
}

/// The string value of `key` in the top-level object of `json`, by a scan
/// that skips nested objects and arrays. Enough for `SDKSettings.json`, as a
/// build script without dependencies has no JSON parser.
fn top_level_string(json: &str, key: &str) -> Option<String> {
    if !json.trim_start().starts_with('{') {
        return None;
    }
    let mut chars = json.chars();
    let mut depth = 0u32;
    // Whether a string at depth 1 is a key: right after `{` or `,`.
    let mut expect_key = false;
    while let Some(c) = chars.next() {
        match c {
            '{' | '[' => {
                depth += 1;
                expect_key = depth == 1;
            }
            '}' | ']' => depth = depth.saturating_sub(1),
            ',' => expect_key = depth == 1,
            '"' => {
                let text = json_string(&mut chars)?;
                if depth == 1 && expect_key && text == key {
                    if chars.by_ref().find(|c| !c.is_whitespace()) != Some(':')
                        || chars.by_ref().find(|c| !c.is_whitespace()) != Some('"')
                    {
                        return None;
                    }
                    return json_string(&mut chars);
                }
                expect_key = false;
            }
            _ => {}
        }
    }
    None
}

/// The rest of a JSON string whose opening quote was read, with each escaped
/// character kept as itself, which keys and version numbers never need.
fn json_string(chars: &mut impl Iterator<Item = char>) -> Option<String> {
    let mut text = String::new();
    loop {
        match chars.next()? {
            '"' => return Some(text),
            '\\' => text.push(chars.next()?),
            c => text.push(c),
        }
    }
}

fn parse_major_minor(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map_or(Some(0), |minor| minor.parse().ok())?;
    Some((major, minor))
}

/// The Swift compilation conditions the bridge gates newer APIs on, for an SDK
/// version.
fn sdk_conditions(version: (u32, u32)) -> Vec<&'static str> {
    let mut conditions = Vec::new();
    if version >= (26, 4) {
        // `SystemLanguageModel.contextSize` and `tokenCount(for:)`.
        conditions.push("FM_SDK_26_4");
    }
    if version >= (27, 0) {
        // The 27 error types, `Response.usage`, `GenerationOptions.samplingMode`,
        // `Attachment`, and `SystemLanguageModel.capabilities`.
        conditions.push("FM_SDK_27");
    }
    conditions
}

fn rustc_deployment_target(target: &str) -> Option<String> {
    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let output = Command::new(rustc)
        .args(["--print", "deployment-target", "--target", target])
        .output()
        .ok()?;

    if !output.status.success() {
        return None;
    }

    let deployment_target = String::from_utf8_lossy(&output.stdout);
    let deployment_target = deployment_target.trim();
    let deployment_target = deployment_target
        .split('=')
        .next_back()
        .unwrap_or(deployment_target)
        .trim();
    if deployment_target.is_empty() {
        None
    } else {
        Some(deployment_target.to_string())
    }
}

fn main() {
    // Setting or unsetting DOCS_RS must rerun this script, or Cargo reuses an
    // output without the bridge's link lines.
    println!("cargo:rerun-if-env-changed=DOCS_RS");

    // Skip Swift compilation when building docs on docs.rs
    // docs.rs builds in a Linux container without Swift toolchain
    if env::var("DOCS_RS").is_ok() {
        println!("cargo:warning=Building on docs.rs - skipping Swift compilation");
        return;
    }

    // Rerun if any Swift source changes
    println!("cargo:rerun-if-changed=swift/");
    println!("cargo:rerun-if-env-changed=IPHONEOS_DEPLOYMENT_TARGET");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    // The SDK decides which APIs the bridge compiles in.
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rerun-if-env-changed=SDKROOT");

    // Get target information
    let target = env::var("TARGET").expect("TARGET environment variable not set by cargo");
    let out_dir = env::var("OUT_DIR").expect("OUT_DIR environment variable not set by cargo");

    // Detect platform
    let is_ios = target.contains("apple-ios");
    // rustc treats `x86_64-apple-ios` as a simulator target, as it does every
    // `-sim` target: its target ABI is `sim`.
    let is_ios_simulator = is_ios
        && (env::var("CARGO_CFG_TARGET_ABI").as_deref() == Ok("sim")
            || target.ends_with("-sim")
            || target == "x86_64-apple-ios");
    let is_ios_device = is_ios && !is_ios_simulator;
    let is_macos = target.contains("apple-darwin");

    if !(is_ios_device || is_ios_simulator || is_macos) {
        panic!(
            "Unsupported target platform: {}. \
             This crate only supports iOS (device or simulator) and macOS targets with deployment target >= 26.0.",
            target
        );
    }

    let (deployment_var, deployment_target) = if is_macos {
        (
            "MACOSX_DEPLOYMENT_TARGET",
            env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "26.0".to_string()),
        )
    } else {
        (
            "IPHONEOS_DEPLOYMENT_TARGET",
            env::var("IPHONEOS_DEPLOYMENT_TARGET").unwrap_or_else(|_| "26.0".to_string()),
        )
    };
    let deployment_major = parse_major_version(&deployment_target).unwrap_or(0);
    if deployment_major < 26 {
        panic!(
            "This crate requires {} >= 26.0 but {} is {}. \
Set {} to 26.0 or higher.",
            if is_macos { "macOS" } else { "iOS" },
            deployment_var,
            deployment_target,
            deployment_var
        );
    }

    println!("cargo:warning=Building for target: {}", target);

    let rust_deployment_target = if is_macos {
        // rustc defaults Apple Silicon macOS binaries to 11.0 when no deployment
        // target is set. Mirror that default here so the fallback stays realistic.
        rustc_deployment_target(&target)
            .unwrap_or_else(|| DEFAULT_MACOS_RUST_DEPLOYMENT_TARGET.to_string())
    } else {
        // Without IPHONEOS_DEPLOYMENT_TARGET, rustc links iOS executables for
        // its own default (10.0 for devices, 14.0 for the simulator), not for
        // the 26.0 the bridge is built for.
        rustc_deployment_target(&target).unwrap_or_else(|| deployment_target.clone())
    };
    let rust_deployment_major = parse_major_version(&rust_deployment_target).unwrap_or(0);
    let use_static_macos = is_macos && rust_deployment_major >= 26;

    if !is_macos && rust_deployment_major < 26 {
        println!(
            "cargo:warning=Rust links iOS executables for iOS {}, below the 26.0 the Swift bridge is built for, so a test or example Cargo links can fail to link, with an undefined ___chkstk_darwin for example. Set IPHONEOS_DEPLOYMENT_TARGET=26.0 or higher. A static library that Xcode links into an app takes the app's deployment target instead.",
            rust_deployment_target
        );
    }

    if is_macos && !use_static_macos {
        println!(
            "cargo:warning=Rust deployment target is {}. Using a macOS dylib bridge because static linking would resolve libswift_Concurrency via @rpath. Set the app deployment target to 26.0+ to enable the static bridge.",
            rust_deployment_target
        );
    }

    // Configure based on platform
    let (lib_name, sdk_name, link_type) = if is_ios_device {
        ("libFoundationModelsFFI.a", Some("iphoneos"), "static")
    } else if is_ios_simulator {
        (
            "libFoundationModelsFFI.a",
            Some("iphonesimulator"),
            "static",
        )
    } else if use_static_macos {
        ("libFoundationModelsFFI.a", Some("macosx"), "static")
    } else if is_macos {
        ("libFoundationModelsFFI.dylib", Some("macosx"), "dylib")
    } else {
        unreachable!("Unsupported target platform: {}", target);
    };

    let lib_path = PathBuf::from(&out_dir).join(lib_name);
    let obj_path = PathBuf::from(&out_dir).join("FoundationModelsFFI.o");

    // Step 1: Compile Swift library
    println!(
        "cargo:warning=Compiling Swift library for {}...",
        if is_ios_device {
            "iOS device"
        } else if is_ios_simulator {
            "iOS simulator"
        } else {
            "macOS"
        }
    );

    let lib_path_str = lib_path
        .to_str()
        .expect("Output path contains invalid UTF-8");
    let obj_path_str = if is_ios_device || is_ios_simulator || use_static_macos {
        Some(
            obj_path
                .to_str()
                .expect("Object output path contains invalid UTF-8"),
        )
    } else {
        None
    };

    let mut cmd = Command::new("swiftc");
    if let Some(obj_path_str) = obj_path_str {
        cmd.args([
            "-emit-object",
            "-parse-as-library",
            "-o",
            obj_path_str,
            "-module-name",
            "FoundationModelsFFI",
            "swift/FoundationModelsFFI.swift",
        ]);
    } else {
        cmd.args([
            "-emit-library",
            "-o",
            lib_path_str,
            "-module-name",
            "FoundationModelsFFI",
            "swift/FoundationModelsFFI.swift",
        ]);
    }

    if env::var("PROFILE")
        .map(|profile| profile == "release")
        .unwrap_or(false)
    {
        cmd.arg("-O");
    }

    if use_static_macos {
        cmd.args([
            "-Xfrontend",
            "-disable-autolink-library",
            "-Xfrontend",
            "swift_Concurrency",
        ]);
    }

    cmd.args(["-framework", "Foundation", "-framework", "FoundationModels"]);

    // Add SDK flag for Apple SDKs
    let selector = sdk_name.map(sdk_selector);
    let sdk_path = if let (Some(sdk_name), Some(selector)) = (sdk_name, selector.as_deref()) {
        let sdk_path = xcrun_sdk_query(selector, "--show-sdk-path").unwrap_or_else(|| {
            panic!(
                "Failed to locate SDK {} via xcrun. Make sure Xcode command line tools are installed.",
                selector
            )
        });
        cmd.args(["-sdk", &sdk_path]);

        let version_text = xcrun_sdk_query(selector, "--show-sdk-version")
            .filter(|text| parse_major_minor(text).is_some())
            .or_else(|| sdk_settings_version(&sdk_path));
        let version = version_text.as_deref().and_then(parse_major_minor);
        match version {
            Some(version) => {
                let conditions = sdk_conditions(version);
                for condition in &conditions {
                    cmd.args(["-D", condition]);
                }
                println!(
                    "cargo:warning=Building the bridge against {} SDK {}.{} with {}",
                    sdk_name,
                    version.0,
                    version.1,
                    if conditions.is_empty() {
                        "the 26.0 API only".to_string()
                    } else {
                        conditions.join(", ")
                    }
                );
            }
            None => println!(
                "cargo:warning=Could not read the {} SDK version; building the bridge with the 26.0 API only.",
                sdk_name
            ),
        }
        if let (Some(version), Some(version_text)) = (version, version_text.as_deref()) {
            match versioned_sdk_settings(&sdk_path, version, version_text) {
                Some(settings) => println!("cargo:rerun-if-changed={}", settings.display()),
                None => println!(
                    "cargo:warning=No versioned SDK beside {}; run `cargo clean -p fm-bindings` after updating Xcode.",
                    sdk_path
                ),
            }
        }
        Some(sdk_path)
    } else {
        None
    };

    if use_static_macos {
        let sdk_path = sdk_path
            .as_deref()
            .expect("SDK path should be available for macOS builds");
        let swift_concurrency_stub =
            PathBuf::from(sdk_path).join("usr/lib/swift/libswift_Concurrency.tbd");
        let copied_stub = PathBuf::from(&out_dir).join("libFoundationModelsSwiftConcurrency.tbd");

        fs::copy(&swift_concurrency_stub, &copied_stub).unwrap_or_else(|err| {
            panic!(
                "Failed to copy Swift concurrency stub from {} to {}: {}",
                swift_concurrency_stub.display(),
                copied_stub.display(),
                err
            )
        });
    }

    // Add target architecture for iOS/macOS
    if is_ios_device || is_ios_simulator {
        let swift_target = if target.starts_with("aarch64-") {
            if is_ios_simulator {
                format!("arm64-apple-ios{}-simulator", deployment_target)
            } else {
                format!("arm64-apple-ios{}", deployment_target)
            }
        } else if target.starts_with("x86_64-") {
            if is_ios_simulator {
                format!("x86_64-apple-ios{}-simulator", deployment_target)
            } else {
                format!("x86_64-apple-ios{}", deployment_target)
            }
        } else {
            target.clone()
        };
        cmd.args(["-target", &swift_target]);
    } else if is_macos {
        let swift_target = if target.starts_with("aarch64-") {
            format!("arm64-apple-macosx{}", deployment_target)
        } else if target.starts_with("x86_64-") {
            format!("x86_64-apple-macosx{}", deployment_target)
        } else {
            target.clone()
        };
        cmd.args(["-target", &swift_target]);
    }

    let status = cmd
        .status()
        .expect("Failed to execute swiftc. Make sure Swift is installed.");

    if !status.success() {
        panic!("Swift compilation failed for target: {}", target);
    }

    // Archive the Swift object into a static library.
    if is_ios_device || is_ios_simulator || use_static_macos {
        let obj_path_str = obj_path_str.expect("Object output path contains invalid UTF-8");

        let mut libtool = Command::new("xcrun");
        if let Some(selector) = selector.as_deref() {
            libtool.args(["--sdk", selector]);
        }
        libtool.args(["libtool", "-static", "-o", lib_path_str, obj_path_str]);

        let status = libtool
            .status()
            .expect("Failed to execute libtool via xcrun.");
        if !status.success() {
            panic!(
                "libtool failed to create static library for target: {}",
                target
            );
        }
    }

    // Step 2: Configure linking
    // Tell cargo to link against our Swift library
    println!("cargo:rustc-link-lib={}=FoundationModelsFFI", link_type);

    // Tell cargo where to find the library (in OUT_DIR)
    println!("cargo:rustc-link-search=native={}", out_dir);

    // Link system frameworks (available on both iOS and macOS)
    println!("cargo:rustc-link-lib=framework=Foundation");
    println!("cargo:rustc-link-lib=framework=FoundationModels");
    // The bridge decodes images with these.
    println!("cargo:rustc-link-lib=framework=CoreGraphics");
    println!("cargo:rustc-link-lib=framework=ImageIO");

    // Link against a uniquely named copy of Apple's Swift concurrency stub.
    // The stub's install name points at /usr/lib/swift/libswift_Concurrency.dylib,
    // which avoids an extra @rpath requirement in downstream app bundles.
    if use_static_macos {
        println!("cargo:rustc-link-lib=dylib=FoundationModelsSwiftConcurrency");
    }
}
