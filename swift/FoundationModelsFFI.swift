// FoundationModelsFFI.swift
// C FFI bridge over Apple's FoundationModels framework, compiled by build.rs.
// Requires macOS 26+ or iOS 26+ with Apple Intelligence enabled; build.rs
// refuses a deployment target below 26.0, so only later APIs need a runtime
// availability check.
//
// build.rs sets these compilation conditions from the SDK it compiles against:
// - FM_SDK_26_4: the SDK declares `SystemLanguageModel.contextSize` and
//   `tokenCount(for:)` (SDK 26.4 or later).
// - FM_SDK_27: the SDK declares the 27.0 error types (`LanguageModelError`,
//   `LanguageModelSession.Error`, `SystemLanguageModel.Error`,
//   `GeneratedContent.ParsingError`), `Response.usage`, `Attachment`,
//   `SystemLanguageModel.capabilities`, and the back-deployed
//   `GenerationOptions.samplingMode` (SDK 27 or later).
//
// Request contract (mirrored in src/ffi.rs and src/session.rs):
// - Rust creates an `FMRequest` with `fm_request_create` before it starts a
//   request, and may cancel it at any time with `fm_request_cancel`. A cancel
//   that arrives before the Swift task starts is kept, and the task never
//   starts.
// - Every request ends with exactly one terminal callback, `onDone` or
//   `onError`, and the bridge calls nothing for that request afterwards.
//   A cancelled request ends with `onError(StatusCode.cancelled)`.
// - Every request runs only on the on-device `SystemLanguageModel`. The bridge
//   never uses `PrivateCloudComputeLanguageModel`, another `LanguageModel`, or a
//   dynamic profile, so no request leaves the device.

import CoreGraphics
import Foundation
import FoundationModels
import ImageIO

// MARK: - Status codes (keep in step with `ffi::status` in src/ffi.rs)

private enum StatusCode: Int32 {
    case ok = 0
    case cancelled = 1
    case exceededContextWindowSize = 2
    case guardrailViolation = 3
    case refusal = 4
    case rateLimited = 5
    case concurrentRequests = 6
    case assetsUnavailable = 7
    case unsupportedLanguageOrLocale = 8
    case unsupportedGuide = 9
    case decodingFailure = 10
    case timeout = 11
    case unsupportedCapability = 12
    case unsupportedTranscriptContent = 13
    case transcriptMutationWhileResponding = 14
    case invalidSchema = 15
    case invalidInput = 16
    case unsupportedOS = 17
    case unknown = 255
}

// MARK: - Availability (keep in step with `ffi::availability` in src/ffi.rs)

@_cdecl("fm_availability")
public func fm_availability() -> Int32 {
    switch SystemLanguageModel.default.availability {
    case .available:
        return 0
    case .unavailable(.appleIntelligenceNotEnabled):
        return 1
    case .unavailable(.deviceNotEligible):
        return 2
    case .unavailable(.modelNotReady):
        return 3
    case .unavailable(_):
        return 4
    @unknown default:
        return 4
    }
}

/// The on-device model's context window in tokens, or -1 when the SDK the
/// bridge was built with does not declare `contextSize` (before 26.4).
@_cdecl("fm_context_size")
public func fm_context_size() -> Int64 {
    #if FM_SDK_26_4
    return Int64(SystemLanguageModel.default.contextSize)
    #else
    return -1
    #endif
}

/// Whether the on-device model takes images: never with an SDK or an OS before
/// 27.0.
@_cdecl("fm_supports_images")
public func fm_supports_images() -> Bool {
    #if FM_SDK_27
    if #available(macOS 27.0, iOS 27.0, visionOS 27.0, *) {
        return SystemLanguageModel.default.capabilities.contains(.vision)
    }
    #endif
    return false
}

// MARK: - Callback plumbing

public typealias FMChunkCallback = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<UInt8>?, Int, Bool) -> Void
public typealias FMDoneCallback = @convention(c) (UnsafeMutableRawPointer?, UnsafePointer<UInt8>?, Int, Int64, Int64) -> Void
public typealias FMErrorCallback = @convention(c) (UnsafeMutableRawPointer?, Int32, UnsafePointer<UInt8>?, Int, Int64, Int64) -> Void
public typealias FMCountCallback = @convention(c) (UnsafeMutableRawPointer?, Int64, Int32, UnsafePointer<UInt8>?, Int) -> Void

/// A failure as the bridge reports it to Rust.
private struct FailureInfo {
    var status: StatusCode
    var message: String
    var contextSize: Int64 = -1
    var tokenCount: Int64 = -1
}

/// Errors the bridge raises itself.
private enum BridgeError: Error {
    case invalidSchema(String)
    case concurrentRequests
}

/// Delivers one request's callbacks, and guarantees that no callback follows
/// its terminal one.
private final class Sink: @unchecked Sendable {
    private let userData: UnsafeMutableRawPointer?
    private let onChunk: FMChunkCallback?
    private let onDone: FMDoneCallback
    private let onError: FMErrorCallback
    private let lock = NSLock()
    private var finished = false

    init(
        userData: UnsafeMutableRawPointer?,
        onChunk: FMChunkCallback?,
        onDone: FMDoneCallback,
        onError: FMErrorCallback
    ) {
        self.userData = userData
        self.onChunk = onChunk
        self.onDone = onDone
        self.onError = onError
    }

    /// Claims the terminal callback. Returns false once a terminal callback was
    /// claimed.
    private func claimTerminal() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        if finished {
            return false
        }
        finished = true
        return true
    }

    private var isFinished: Bool {
        lock.lock()
        defer { lock.unlock() }
        return finished
    }

    /// Delivers text appended to what earlier chunks delivered, or, with
    /// `replace`, the whole text so far in place of it.
    func chunk(_ bytes: [UInt8], replace: Bool) {
        guard let onChunk, replace || !bytes.isEmpty, !isFinished else {
            return
        }
        bytes.withUnsafeBufferPointer { buffer in
            onChunk(userData, buffer.baseAddress, buffer.count, replace)
        }
    }

    func done(_ text: String, inputTokens: Int64, outputTokens: Int64) {
        guard claimTerminal() else {
            return
        }
        let bytes = Array(text.utf8)
        bytes.withUnsafeBufferPointer { buffer in
            onDone(userData, buffer.baseAddress, buffer.count, inputTokens, outputTokens)
        }
    }

    func fail(_ failure: FailureInfo) {
        guard claimTerminal() else {
            return
        }
        let bytes = Array(failure.message.utf8)
        bytes.withUnsafeBufferPointer { buffer in
            onError(
                userData, failure.status.rawValue, buffer.baseAddress, buffer.count,
                failure.contextSize, failure.tokenCount)
        }
    }
}

// MARK: - Requests and cancellation

/// One request's cancellation state. Rust owns one reference from
/// `fm_request_create` until `fm_request_release`; the request's task holds
/// another while it runs.
private final class FMRequest: @unchecked Sendable {
    private let lock = NSLock()
    private var cancelled = false
    private var task: Task<Void, Never>?
    private var promptImages: [CGImage] = []

    /// The images of the request's prompt, in the order Rust added them.
    var images: [CGImage] {
        lock.lock()
        defer { lock.unlock() }
        return promptImages
    }

    func add(_ image: CGImage) {
        lock.lock()
        defer { lock.unlock() }
        promptImages.append(image)
    }

    /// Starts `operation` in a detached task, unless the request was cancelled
    /// first. Returns false, and starts nothing, if it was.
    func start(_ operation: @escaping @Sendable () async -> Void) -> Bool {
        lock.lock()
        defer { lock.unlock() }
        if cancelled {
            return false
        }
        task = Task.detached(operation: operation)
        return true
    }

    func cancel() {
        lock.lock()
        cancelled = true
        let task = self.task
        lock.unlock()
        task?.cancel()
    }

    var isCancelled: Bool {
        lock.lock()
        defer { lock.unlock() }
        return cancelled
    }
}

@_cdecl("fm_request_create")
public func fm_request_create() -> UnsafeMutableRawPointer {
    return Unmanaged.passRetained(FMRequest()).toOpaque()
}

@_cdecl("fm_request_cancel")
public func fm_request_cancel(requestPtr: UnsafeMutableRawPointer) {
    Unmanaged<FMRequest>.fromOpaque(requestPtr).takeUnretainedValue().cancel()
}

@_cdecl("fm_request_release")
public func fm_request_release(requestPtr: UnsafeMutableRawPointer) {
    Unmanaged<FMRequest>.fromOpaque(requestPtr).release()
}

// MARK: - Images

/// The longest side, in pixels, of an image the framework receives. It scales
/// images down itself, but its transcript keeps them at the size it was given.
private let maximumImageSide = 2048

/// The most pixels an image file may declare. Decoding takes memory for each
/// of them, however small the file is.
private let maximumImagePixels = 150_000_000

/// Why `decodeImage` refused an image.
private struct ImageRefusal: Error {
    let message: String
}

/// The main image in `data`, upright and at most `maximumImageSide` long: the
/// one a HEIC file marks as primary, or the first of any other format. The
/// bridge decodes images itself because `Attachment(imageURL:)` cannot report a
/// file it cannot read.
private func decodeImage(_ data: Data) throws -> CGImage {
    let undecodable = ImageRefusal(message: "the image does not decode")
    guard let source = CGImageSourceCreateWithData(data as CFData, nil) else {
        throw undecodable
    }
    let index = CGImageSourceGetPrimaryImageIndex(source)
    guard
        let properties = CGImageSourceCopyPropertiesAtIndex(source, index, nil) as? [CFString: Any],
        let width = properties[kCGImagePropertyPixelWidth] as? Int,
        let height = properties[kCGImagePropertyPixelHeight] as? Int,
        width > 0, height > 0
    else {
        throw undecodable
    }
    // Divided, because the product of two declared sizes can overflow.
    guard width <= maximumImagePixels / height else {
        throw ImageRefusal(message: "the image has more than \(maximumImagePixels) pixels")
    }
    let options: [CFString: Any] = [
        kCGImageSourceCreateThumbnailFromImageAlways: true,
        kCGImageSourceCreateThumbnailWithTransform: true,
        kCGImageSourceThumbnailMaxPixelSize: maximumImageSide,
        // Decodes now, not when the framework first draws the image.
        kCGImageSourceShouldCacheImmediately: true,
    ]
    guard let image = CGImageSourceCreateThumbnailAtIndex(source, index, options as CFDictionary)
    else {
        throw undecodable
    }
    // A file that is cut short can still give an image, with its missing part
    // blank, and ImageIO's status then calls it complete, so it is not checked.
    guard let opaque = drawnOnWhite(image) else {
        throw ImageRefusal(message: "the image cannot be drawn")
    }
    return opaque
}

/// `image` on a white background if it can have transparent parts, which the
/// model would see as black, dark text on them included. Nil if there is no
/// memory for the copy.
private func drawnOnWhite(_ image: CGImage) -> CGImage? {
    switch image.alphaInfo {
    case .none, .noneSkipFirst, .noneSkipLast:
        return image
    default:
        break
    }
    // SDK 27.3 deprecates this initializer for one that takes a `CGBitmapInfo`,
    // which the older SDKs do not have.
    guard let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
        let context = CGContext(
            data: nil, width: image.width, height: image.height, bitsPerComponent: 8,
            bytesPerRow: 0, space: colorSpace, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)
    else {
        return nil
    }
    let bounds = CGRect(x: 0, y: 0, width: image.width, height: image.height)
    context.setFillColor(gray: 1, alpha: 1)
    context.fill(bounds)
    context.draw(image, in: bounds)
    return context.makeImage()
}

/// Decodes the `count` bytes of an image file and adds the image to a request
/// that has not started. Returns a status and, for a failure, a description in
/// `outMessage` that the caller frees with `fm_free_string`.
@_cdecl("fm_request_add_image")
public func fm_request_add_image(
    requestPtr: UnsafeMutableRawPointer,
    bytes: UnsafePointer<UInt8>,
    count: Int,
    outMessage: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
) -> Int32 {
    func refuse(_ status: StatusCode, _ message: String) -> Int32 {
        outMessage?.pointee = copyCString(message)
        return status.rawValue
    }
    #if FM_SDK_27
    guard #available(macOS 27.0, iOS 27.0, visionOS 27.0, *) else {
        return refuse(.unsupportedOS, "Images need macOS 27 or iOS 27")
    }
    guard fm_supports_images() else {
        return refuse(.unsupportedCapability, "The on-device model does not take images")
    }
    do {
        // A Rust thread has no autorelease pool of its own.
        let image = try autoreleasepool {
            try decodeImage(Data(bytes: bytes, count: count))
        }
        Unmanaged<FMRequest>.fromOpaque(requestPtr).takeUnretainedValue().add(image)
        return StatusCode.ok.rawValue
    } catch {
        let refusal = error as? ImageRefusal
        return refuse(.invalidInput, refusal?.message ?? String(describing: error))
    }
    #else
    return refuse(.unsupportedOS, "Images need a bridge built with SDK 27 or later")
    #endif
}

/// The prompt of a request with images: its text, then the images. Nil for a
/// request without any, which sends its text as a `String`. A request has
/// images only where `fm_request_add_image` accepted them.
private func makeImagePrompt(_ text: String, images: [CGImage]) -> Prompt? {
    #if FM_SDK_27
    if #available(macOS 27.0, iOS 27.0, visionOS 27.0, *), !images.isEmpty {
        let attachments: [Attachment<ImageAttachmentContent>] = images.map { Attachment($0) }
        return Prompt {
            text
            attachments
        }
    }
    #endif
    return nil
}

// MARK: - Error mapping

private func cancelledFailure() -> FailureInfo {
    return FailureInfo(status: .cancelled, message: "Cancelled")
}

/// Maps an error a request threw. A cancelled request reports a cancellation
/// whatever the framework threw for it.
private func mapFailure(_ error: Error, request: FMRequest) -> FailureInfo {
    if request.isCancelled || Task.isCancelled || error is CancellationError {
        return cancelledFailure()
    }
    return mapError(error)
}

/// Maps an error the framework or the bridge threw.
private func mapError(_ error: Error) -> FailureInfo {
    if error is CancellationError {
        return cancelledFailure()
    }
    if let bridgeError = error as? BridgeError {
        switch bridgeError {
        case .invalidSchema(let message):
            return FailureInfo(status: .invalidSchema, message: message)
        case .concurrentRequests:
            return FailureInfo(
                status: .concurrentRequests,
                message: "The session is still responding to another request")
        }
    }
    #if FM_SDK_27
    if #available(macOS 27.0, iOS 27.0, visionOS 27.0, *) {
        if let failure = mapModernError(error) {
            return failure
        }
    }
    #endif
    if let generationError = error as? LanguageModelSession.GenerationError {
        return mapGenerationError(generationError)
    }
    return FailureInfo(status: .unknown, message: String(describing: error))
}

/// The errors of apps built against the 26 SDKs, and of any build running on
/// a 26 OS.
private func mapGenerationError(_ error: LanguageModelSession.GenerationError) -> FailureInfo {
    switch error {
    case .exceededContextWindowSize(let context):
        return FailureInfo(status: .exceededContextWindowSize, message: context.debugDescription)
    case .assetsUnavailable(let context):
        return FailureInfo(status: .assetsUnavailable, message: context.debugDescription)
    case .guardrailViolation(let context):
        return FailureInfo(status: .guardrailViolation, message: context.debugDescription)
    case .unsupportedGuide(let context):
        return FailureInfo(status: .unsupportedGuide, message: context.debugDescription)
    case .unsupportedLanguageOrLocale(let context):
        return FailureInfo(status: .unsupportedLanguageOrLocale, message: context.debugDescription)
    case .decodingFailure(let context):
        return FailureInfo(status: .decodingFailure, message: context.debugDescription)
    case .rateLimited(let context):
        return FailureInfo(status: .rateLimited, message: context.debugDescription)
    case .concurrentRequests(let context):
        return FailureInfo(status: .concurrentRequests, message: context.debugDescription)
    case .refusal(_, let context):
        return FailureInfo(status: .refusal, message: context.debugDescription)
    @unknown default:
        return FailureInfo(status: .unknown, message: String(describing: error))
    }
}

#if FM_SDK_27
/// The errors that apps built against the 27 SDKs receive on a 27 OS, where
/// they replace `LanguageModelSession.GenerationError`.
@available(macOS 27.0, iOS 27.0, visionOS 27.0, *)
private func mapModernError(_ error: Error) -> FailureInfo? {
    if let error = error as? LanguageModelError {
        switch error {
        case .contextSizeExceeded(let detail):
            return FailureInfo(
                status: .exceededContextWindowSize, message: detail.debugDescription,
                contextSize: Int64(detail.contextSize), tokenCount: Int64(detail.tokenCount))
        case .rateLimited(let detail):
            return FailureInfo(status: .rateLimited, message: detail.debugDescription)
        case .refusal(let detail):
            return FailureInfo(status: .refusal, message: detail.debugDescription)
        case .timeout(let detail):
            return FailureInfo(status: .timeout, message: detail.debugDescription)
        case .guardrailViolation(let detail):
            return FailureInfo(status: .guardrailViolation, message: detail.debugDescription)
        case .unsupportedCapability(let detail):
            return FailureInfo(status: .unsupportedCapability, message: detail.debugDescription)
        case .unsupportedTranscriptContent(let detail):
            return FailureInfo(
                status: .unsupportedTranscriptContent, message: detail.debugDescription)
        case .unsupportedGenerationGuide(let detail):
            return FailureInfo(status: .unsupportedGuide, message: detail.debugDescription)
        case .unsupportedLanguageOrLocale(let detail):
            return FailureInfo(
                status: .unsupportedLanguageOrLocale, message: detail.debugDescription)
        @unknown default:
            return FailureInfo(status: .unknown, message: String(describing: error))
        }
    }
    if let error = error as? LanguageModelSession.Error {
        switch error {
        case .concurrentRequests:
            return FailureInfo(
                status: .concurrentRequests,
                message: "The session is still responding to another request")
        case .transcriptMutationWhileResponding:
            return FailureInfo(
                status: .transcriptMutationWhileResponding,
                message: "The transcript changed while the session was responding")
        @unknown default:
            return FailureInfo(status: .unknown, message: String(describing: error))
        }
    }
    if let error = error as? SystemLanguageModel.Error {
        switch error {
        case .assetsUnavailable(let detail):
            return FailureInfo(status: .assetsUnavailable, message: detail.debugDescription)
        @unknown default:
            return FailureInfo(status: .unknown, message: String(describing: error))
        }
    }
    if error is GeneratedContent.ParsingError {
        return FailureInfo(status: .decodingFailure, message: String(describing: error))
    }
    return nil
}
#endif

// MARK: - Models, options, and usage

/// Guardrails: 0 is `.default`, 1 is `.permissiveContentTransformations`.
private func makeModel(guardrails: Int32) -> SystemLanguageModel {
    switch guardrails {
    case 1:
        return SystemLanguageModel(useCase: .general, guardrails: .permissiveContentTransformations)
    default:
        return SystemLanguageModel.default
    }
}

/// Sampling mode: 0 lets the system choose, 1 is greedy, 2 is top-k, and 3 is
/// a probability threshold. A non-positive `maximumResponseTokens` sets none.
private func makeOptions(
    samplingMode: Int32,
    topK: Int,
    probabilityThreshold: Double,
    hasSeed: Bool,
    seed: UInt64,
    hasTemperature: Bool,
    temperature: Double,
    maximumResponseTokens: Int
) -> GenerationOptions {
    var options = GenerationOptions()
    let seedValue: UInt64? = hasSeed ? seed : nil
    var sampling: GenerationOptions.SamplingMode?
    switch samplingMode {
    case 1:
        sampling = .greedy
    case 2:
        sampling = .random(top: topK, seed: seedValue)
    case 3:
        sampling = .random(probabilityThreshold: probabilityThreshold, seed: seedValue)
    default:
        sampling = nil
    }
    if let sampling {
        #if FM_SDK_27
        options.samplingMode = sampling
        #else
        options.sampling = sampling
        #endif
    }
    if hasTemperature {
        options.temperature = temperature
    }
    if maximumResponseTokens > 0 {
        options.maximumResponseTokens = maximumResponseTokens
    }
    return options
}

/// Input and output token counts, or -1 when the SDK or the OS has none
/// (before 27.0).
private func usageOf<Content>(_ response: LanguageModelSession.Response<Content>) -> (Int64, Int64)
where Content: Generable {
    #if FM_SDK_27
    if #available(macOS 27.0, iOS 27.0, visionOS 27.0, *) {
        return (
            Int64(response.usage.input.totalTokenCount),
            Int64(response.usage.output.totalTokenCount)
        )
    }
    #endif
    return (-1, -1)
}

/// Waits briefly for a session to finish an earlier request, since starting a
/// request while it responds is refused. Rust already runs one request at a
/// time per session; this covers a stream that a cancellation broke off and
/// that the framework still reports as responding for a moment.
private func waitUntilIdle(_ session: LanguageModelSession) async throws {
    let deadline = ContinuousClock.now + .seconds(2)
    while session.isResponding {
        if ContinuousClock.now >= deadline {
            throw BridgeError.concurrentRequests
        }
        try await Task.sleep(nanoseconds: 20_000_000)
    }
}

/// Sleeps for `nanoseconds`, also in a cancelled task, where `Task.sleep`
/// returns at once.
private func sleepIgnoringCancellation(nanoseconds: UInt64) async {
    await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
        DispatchQueue.global().asyncAfter(deadline: .now() + .nanoseconds(Int(nanoseconds))) {
            continuation.resume()
        }
    }
}

/// Waits, up to two seconds, until the framework has taken a request it
/// stopped out of the transcript: until it no longer responds and the
/// transcript is back to the `entriesBefore` entries it had before the
/// request (nil when the request never reached the framework). The framework
/// stops responding before it removes the request's entries, and a request
/// sent in between fails with `unsupportedTranscriptContent`, so a stopped
/// request reports its cancellation only once they are gone.
private func waitForStoppedRequestRemoval(
    _ session: LanguageModelSession, entriesBefore: Int?
) async {
    guard let entriesBefore else {
        return
    }
    let deadline = ContinuousClock.now + .seconds(2)
    while session.isResponding || session.transcript.count > entriesBefore {
        if ContinuousClock.now >= deadline {
            return
        }
        await sleepIgnoringCancellation(nanoseconds: 20_000_000)
    }
}

private func copyCString(_ string: String) -> UnsafeMutablePointer<CChar>? {
    return strdup(string)
}

// MARK: - Session lifecycle

/// Creates a session on the on-device model with optional instructions.
@_cdecl("fm_session_create")
public func fm_session_create(
    instructions: UnsafePointer<CChar>?,
    guardrails: Int32
) -> UnsafeMutableRawPointer? {
    let session = LanguageModelSession(
        model: makeModel(guardrails: guardrails),
        tools: [],
        instructions: instructions.map { String(cString: $0) }
    )
    return Unmanaged.passRetained(session).toOpaque()
}

/// Creates a session from a transcript serialized by `fm_session_transcript_json`.
/// On failure returns NULL and, when `outMessage` is not NULL, a description
/// the caller frees with `fm_free_string`.
@_cdecl("fm_session_create_from_transcript_json")
public func fm_session_create_from_transcript_json(
    transcriptJson: UnsafePointer<CChar>,
    guardrails: Int32,
    outMessage: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
) -> UnsafeMutableRawPointer? {
    let json = String(cString: transcriptJson)
    do {
        // A Rust thread has no autorelease pool, and a transcript can hold images.
        let transcript = try autoreleasepool {
            try JSONDecoder().decode(Transcript.self, from: Data(json.utf8))
        }
        let session = LanguageModelSession(
            model: makeModel(guardrails: guardrails),
            tools: [],
            transcript: transcript
        )
        return Unmanaged.passRetained(session).toOpaque()
    } catch {
        outMessage?.pointee = copyCString(String(describing: error))
        return nil
    }
}

/// Creates a session from typed history: optional instructions, then `count`
/// entries whose `roles[i]` is 0 for a prompt and 1 for a response, with the
/// text `texts[i]`. Returns NULL for an unknown role or a NULL text.
@_cdecl("fm_session_create_from_entries")
public func fm_session_create_from_entries(
    instructions: UnsafePointer<CChar>?,
    roles: UnsafePointer<Int32>?,
    texts: UnsafePointer<UnsafePointer<CChar>?>?,
    count: Int,
    guardrails: Int32
) -> UnsafeMutableRawPointer? {
    var entries: [Transcript.Entry] = []
    if let instructions {
        let segment = Transcript.Segment.text(
            Transcript.TextSegment(content: String(cString: instructions)))
        entries.append(.instructions(Transcript.Instructions(segments: [segment], toolDefinitions: [])))
    }
    if count > 0 {
        guard let roles, let texts else {
            return nil
        }
        for index in 0..<count {
            guard let text = texts[index] else {
                return nil
            }
            let segment = Transcript.Segment.text(
                Transcript.TextSegment(content: String(cString: text)))
            switch roles[index] {
            case 0:
                entries.append(.prompt(Transcript.Prompt(segments: [segment])))
            case 1:
                entries.append(.response(Transcript.Response(assetIDs: [], segments: [segment])))
            default:
                return nil
            }
        }
    }
    let session = LanguageModelSession(
        model: makeModel(guardrails: guardrails),
        tools: [],
        transcript: Transcript(entries: entries)
    )
    return Unmanaged.passRetained(session).toOpaque()
}

@_cdecl("fm_session_release")
public func fm_session_release(sessionPtr: UnsafeMutableRawPointer) {
    Unmanaged<LanguageModelSession>.fromOpaque(sessionPtr).release()
}

/// The session's transcript as JSON, or NULL on failure with a description in
/// `outMessage`. The caller frees both with `fm_free_string`.
@_cdecl("fm_session_transcript_json")
public func fm_session_transcript_json(
    sessionPtr: UnsafeMutableRawPointer,
    outMessage: UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?
) -> UnsafeMutablePointer<CChar>? {
    let session = Unmanaged<LanguageModelSession>.fromOpaque(sessionPtr).takeUnretainedValue()
    do {
        // A Rust thread has no autorelease pool, and a transcript can hold images.
        let data = try autoreleasepool {
            try JSONEncoder().encode(session.transcript)
        }
        guard let json = String(data: data, encoding: .utf8) else {
            outMessage?.pointee = copyCString("The transcript did not encode as UTF-8")
            return nil
        }
        return copyCString(json)
    } catch {
        outMessage?.pointee = copyCString(String(describing: error))
        return nil
    }
}

@_cdecl("fm_free_string")
public func fm_free_string(ptr: UnsafeMutablePointer<CChar>?) {
    free(ptr)
}

// MARK: - Responses

/// Generates a complete response. With a `jsonSchema`, the output follows that
/// schema (the JSON form of `GenerationSchema`'s Codable encoding) and the
/// response's text is the generated content's JSON. `jsonString` takes the
/// keys from a dictionary, so their order is not the generation order (the
/// schema's `x-order`) and changes from one process to the next. Reports
/// through `onDone` or `onError` only.
@_cdecl("fm_session_respond")
public func fm_session_respond(
    sessionPtr: UnsafeMutableRawPointer,
    requestPtr: UnsafeMutableRawPointer,
    prompt: UnsafePointer<CChar>,
    samplingMode: Int32,
    topK: Int,
    probabilityThreshold: Double,
    hasSeed: Bool,
    seed: UInt64,
    hasTemperature: Bool,
    temperature: Double,
    maximumResponseTokens: Int,
    jsonSchema: UnsafePointer<CChar>?,
    includeSchemaInPrompt: Bool,
    userData: UnsafeMutableRawPointer?,
    onDone: FMDoneCallback,
    onError: FMErrorCallback
) {
    let sink = Sink(userData: userData, onChunk: nil, onDone: onDone, onError: onError)
    let session = Unmanaged<LanguageModelSession>.fromOpaque(sessionPtr).takeUnretainedValue()
    let request = Unmanaged<FMRequest>.fromOpaque(requestPtr).takeUnretainedValue()
    let promptText = String(cString: prompt)
    let imagePrompt = makeImagePrompt(promptText, images: request.images)
    let schemaText = jsonSchema.map { String(cString: $0) }
    let options = makeOptions(
        samplingMode: samplingMode, topK: topK, probabilityThreshold: probabilityThreshold,
        hasSeed: hasSeed, seed: seed, hasTemperature: hasTemperature, temperature: temperature,
        maximumResponseTokens: maximumResponseTokens)

    let started = request.start {
        var entriesBefore: Int?
        do {
            try await waitUntilIdle(session)
            try Task.checkCancellation()
            entriesBefore = session.transcript.count
            let text: String
            let usage: (Int64, Int64)
            if let schemaText {
                let schema: GenerationSchema
                do {
                    schema = try JSONDecoder().decode(
                        GenerationSchema.self, from: Data(schemaText.utf8))
                } catch {
                    throw BridgeError.invalidSchema(String(describing: error))
                }
                let response =
                    if let imagePrompt {
                        try await session.respond(
                            to: imagePrompt,
                            schema: schema,
                            includeSchemaInPrompt: includeSchemaInPrompt,
                            options: options
                        )
                    } else {
                        try await session.respond(
                            to: promptText,
                            schema: schema,
                            includeSchemaInPrompt: includeSchemaInPrompt,
                            options: options
                        )
                    }
                text = response.content.jsonString
                usage = usageOf(response)
            } else {
                let response =
                    if let imagePrompt {
                        try await session.respond(to: imagePrompt, options: options)
                    } else {
                        try await session.respond(to: promptText, options: options)
                    }
                text = response.content
                usage = usageOf(response)
            }
            // The framework completed the request, and keeps it in the
            // transcript even if the cancel came first.
            if request.isCancelled || Task.isCancelled {
                sink.fail(cancelledFailure())
            } else {
                sink.done(text, inputTokens: usage.0, outputTokens: usage.1)
            }
        } catch {
            let failure = mapFailure(error, request: request)
            if failure.status == .cancelled {
                await waitForStoppedRequestRemoval(session, entriesBefore: entriesBefore)
            }
            sink.fail(failure)
        }
    }
    if !started {
        sink.fail(cancelledFailure())
    }
}

/// Streams a response. `onChunk` receives UTF-8 text that extends what earlier
/// chunks delivered or, with its `replace` flag, the whole text so far in place
/// of it; `onDone` receives the whole text, which the chunks always add up to.
@_cdecl("fm_session_stream")
public func fm_session_stream(
    sessionPtr: UnsafeMutableRawPointer,
    requestPtr: UnsafeMutableRawPointer,
    prompt: UnsafePointer<CChar>,
    samplingMode: Int32,
    topK: Int,
    probabilityThreshold: Double,
    hasSeed: Bool,
    seed: UInt64,
    hasTemperature: Bool,
    temperature: Double,
    maximumResponseTokens: Int,
    userData: UnsafeMutableRawPointer?,
    onChunk: FMChunkCallback,
    onDone: FMDoneCallback,
    onError: FMErrorCallback
) {
    let sink = Sink(userData: userData, onChunk: onChunk, onDone: onDone, onError: onError)
    let session = Unmanaged<LanguageModelSession>.fromOpaque(sessionPtr).takeUnretainedValue()
    let request = Unmanaged<FMRequest>.fromOpaque(requestPtr).takeUnretainedValue()
    let promptText = String(cString: prompt)
    let imagePrompt = makeImagePrompt(promptText, images: request.images)
    let options = makeOptions(
        samplingMode: samplingMode, topK: topK, probabilityThreshold: probabilityThreshold,
        hasSeed: hasSeed, seed: seed, hasTemperature: hasTemperature, temperature: temperature,
        maximumResponseTokens: maximumResponseTokens)

    let started = request.start {
        var entriesBefore: Int?
        do {
            try await waitUntilIdle(session)
            try Task.checkCancellation()
            entriesBefore = session.transcript.count
            let stream =
                if let imagePrompt {
                    session.streamResponse(to: imagePrompt, options: options)
                } else {
                    session.streamResponse(to: promptText, options: options)
                }
            var delivered = ""
            var latest = ""
            for try await snapshot in stream {
                if request.isCancelled || Task.isCancelled {
                    break
                }
                latest = snapshot.content
                deliver(withoutTrailingReplacement(latest), after: &delivered, to: sink)
            }
            if request.isCancelled || Task.isCancelled {
                // A cancelled task ends the stream as completion does, without
                // an error, so a stream that ended under a cancel counts as
                // stopped. One the framework did complete just as the cancel
                // came, during its last snapshot, keeps its turn, and the wait
                // then lasts its whole two seconds.
                await waitForStoppedRequestRemoval(session, entriesBefore: entriesBefore)
                sink.fail(cancelledFailure())
            } else {
                deliver(latest, after: &delivered, to: sink)
                sink.done(latest, inputTokens: -1, outputTokens: -1)
            }
        } catch {
            let failure = mapFailure(error, request: request)
            if failure.status == .cancelled {
                await waitForStoppedRequestRemoval(session, entriesBefore: entriesBefore)
            }
            sink.fail(failure)
        }
    }
    if !started {
        sink.fail(cancelledFailure())
    }
}

/// Delivers `text`, the whole text so far, as the bytes it appends to
/// `delivered`, or as a replacement when it does not extend `delivered`.
/// Because both are whole strings, an appended run always starts on a
/// Unicode scalar boundary.
private func deliver(_ text: String, after delivered: inout String, to sink: Sink) {
    let textUTF8 = text.utf8
    let deliveredUTF8 = delivered.utf8
    if textUTF8.starts(with: deliveredUTF8) {
        sink.chunk(Array(textUTF8.dropFirst(deliveredUTF8.count)), replace: false)
    } else {
        sink.chunk(Array(textUTF8), replace: true)
    }
    delivered = text
}

/// `text` without its trailing U+FFFD scalars. A snapshot may end in a
/// replacement character where a multi-byte character is not complete yet;
/// holding it back until the next snapshot avoids a replacement chunk. The
/// stream's end delivers whatever was held back.
private func withoutTrailingReplacement(_ text: String) -> String {
    let scalars = text.unicodeScalars
    var end = scalars.endIndex
    while end > scalars.startIndex {
        let previous = scalars.index(before: end)
        guard scalars[previous] == "\u{FFFD}" else {
            break
        }
        end = previous
    }
    return String(scalars[..<end])
}

// MARK: - Token counting

/// Counts the tokens of `text` as a prompt (`kind` 0) or as instructions
/// (`kind` 1). Reports once through `onCount`: a count with status 0, or -1
/// with a status and a message. Needs the 26.4 SDK and a 26.4 OS.
@_cdecl("fm_token_count")
public func fm_token_count(
    kind: Int32,
    text: UnsafePointer<CChar>,
    userData: UnsafeMutableRawPointer?,
    onCount: FMCountCallback
) {
    let value = String(cString: text)
    let context = UnsafeUserData(pointer: userData)
    func report(_ count: Int64, _ status: StatusCode, _ message: String) {
        let bytes = Array(message.utf8)
        bytes.withUnsafeBufferPointer { buffer in
            onCount(context.pointer, count, status.rawValue, buffer.baseAddress, buffer.count)
        }
    }
    #if FM_SDK_26_4
    if #available(macOS 26.4, iOS 26.4, visionOS 26.4, *) {
        Task.detached {
            do {
                let model = SystemLanguageModel.default
                let count: Int
                if kind == 1 {
                    count = try await model.tokenCount(for: Instructions(value))
                } else {
                    count = try await model.tokenCount(for: value.promptRepresentation)
                }
                report(Int64(count), .ok, "")
            } catch {
                let failure = mapError(error)
                report(-1, failure.status, failure.message)
            }
        }
        return
    }
    #endif
    report(-1, .unsupportedOS, "Token counting needs the 26.4 SDK and macOS 26.4 or iOS 26.4")
}

private struct UnsafeUserData: @unchecked Sendable {
    let pointer: UnsafeMutableRawPointer?
}
