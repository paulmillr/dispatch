@preconcurrency import AVFoundation
import Foundation
import WhisperEngine

/// Owns a serial queue and one lazily loaded model that unloads after an idle window.
final class IdleModelCache<Model>: @unchecked Sendable {
    private let queue: DispatchQueue
    private let idle: TimeInterval
    private let loadModel: @Sendable (URL) throws -> Model
    private var loaded: (url: URL, model: Model)?
    private var generation = 0

    init(label: String, idle: TimeInterval, load: @escaping @Sendable (URL) throws -> Model) {
        self.queue = DispatchQueue(label: label, qos: .userInitiated)
        self.idle = idle
        self.loadModel = load
    }

    func preload(_ url: URL) {
        queue.async { [self] in
            _ = try? model(for: url)
            scheduleUnload()
        }
    }

    func unload() {
        queue.async { [self] in
            generation += 1
            loaded = nil
        }
    }

    func use<Output: Sendable>(_ url: URL, _ body: @escaping @Sendable (Model) throws -> Output) async throws -> Output {
        try await withCheckedThrowingContinuation { continuation in
            queue.async { [self] in
                continuation.resume(with: Result {
                    let model = try self.model(for: url)
                    defer { scheduleUnload() }
                    return try body(model)
                })
            }
        }
    }

    private func model(for url: URL) throws -> Model {
        if let loaded, loaded.url == url { return loaded.model }
        loaded = nil
        let model = try loadModel(url)
        loaded = (url, model)
        return model
    }

    private func scheduleUnload() {
        generation += 1
        let scheduled = generation
        queue.asyncAfter(deadline: .now() + idle) { [weak self] in
            guard let self, self.generation == scheduled else { return }
            self.loaded = nil
        }
    }
}

/// Runs Whisper (WhisperEngine, Packages/WhisperEngine: whisper.cpp in Swift) on its own queue: loading a model and
/// transcribing block for up to seconds. The last model stays loaded for a few minutes after a transcript, so
/// dictating again starts at once, and is freed after that (a model takes 0.3 to 1 GB).
final class WhisperTranscriber: StretchTranscriber, @unchecked Sendable {
    static let shared = WhisperTranscriber()

    /// Whisper's input: 16 kHz mono float samples.
    static let sampleRate = 16_000.0

    /// Whisper hears 30 s at a time; a stretch is cut before.
    let longest = Int(sampleRate) * 28

    private let cache: IdleModelCache<WhisperSession>

    init(idle: TimeInterval = 180) {
        self.cache = IdleModelCache(label: "yachts.dispatch.whisper", idle: idle, load: Self.loadSession)
    }

    /// Loads the model ahead of a transcript (dictation starts it while the user speaks).
    func preload(_ model: URL) { cache.preload(model) }

    /// The text Whisper hears in `samples` (16 kHz mono), and the language it heard (nil when it heard nothing).
    func transcribe(_ samples: [Float], model: URL, language: String? = nil) async throws -> (text: String, language: String?) {
        try await cache.use(model) { session in
            // Under half a second of audio is noise to Whisper (it hallucinates a phrase): nothing was said.
            guard samples.count >= Int(Self.sampleRate) / 2 else { return ("", nil) }
            // Greedy sampling, no timestamps, no context, blanks suppressed: the session's one configuration. A nil
            // language is detected from the first window ("auto").
            let threads = max(1, min(8, ProcessInfo.processInfo.activeProcessorCount - 2))
            let result: WhisperResult
            do {
                result = try session.transcribe(samples: samples, language: language, threads: threads)
            } catch {
                throw DictationError.whisperFailed
            }
            // Every segment's text, concatenated.
            let text = Self.clean(result.text)
            return (text, text.isEmpty ? nil : result.language)
        }
    }

    /// Whisper marks what it heard but couldn't transcribe as "[BLANK_AUDIO]", and a recording of no speech as
    /// "(music)" and the like.
    static func clean(_ text: String) -> String {
        let words = text.replacingOccurrences(of: #"\[[^\]]*\]"#, with: " ", options: .regularExpression)
            .replacingOccurrences(of: #"\s+"#, with: " ", options: .regularExpression)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        return words.range(of: #"^\([^()]*\)$"#, options: .regularExpression) != nil ? "" : words
    }

    /// The session for `model`: runs on Metal, with a CPU fallback on macOS.
    private static func loadSession(for model: URL) throws -> WhisperSession {
        do {
            let file = try WhisperModelFile.load(model)
            // Metal when the device has it and its kernels compile. The CPU backend (Accelerate) holds every
            // weight as Float32, about four times the q8_0 file (small 1 GB, turbo 3 GB): a fallback on the Mac,
            // past the memory an iPhone app may use.
            let inference: any WhisperInference
            if let backend = try? MetalBackend() {
                inference = try WhisperEngine.WhisperModel(file: file, backend: backend)
            } else {
                #if os(iOS)
                throw DictationError.whisperFailed
                #else
                inference = try WhisperEngine.WhisperModel(file: file, backend: CPUBackend())
                #endif
            }
            return WhisperSession(inference: inference, filters: file.filters)
        } catch {
            throw DictationError.whisperFailed
        }
    }
}
