# Dictation

Chat dictation and voice commands on the Mac and iPhone. The engine is the local Swift package `Packages/Dictation`,
linked by both apps; shared app-side declarations in `Dispatch/Chat/DictationModels.swift` give each app process its
own model store and dictation instance (the package has no singletons). What
it downloads and stores is in [security](security.md#dictation).

## Engines

`DictationEngine` (`Packages/Dictation/Sources/Dictation/DictationModels.swift`):

- **Apple** (default): the system's on-device recognizer (`AppleTranscriber.swift`: SpeechAnalyzer with
  SpeechTranscriber where supported, otherwise DictationTranscriber; SFSpeechRecognizer on older Macs).
  The system manages the language asset and downloads it on first use if needed.
- **Whisper**: `Packages/WhisperEngine`, whisper.cpp 1.9.5 rewritten in Swift (ggml model files, mel, encoder and
  decoder, greedy decoding with temperature fallback). q8_0 models (`WhisperModel`: Small, Large v3 Turbo) download
  from Hugging Face with a pinned size and SHA-256.
  - Metal runs upstream ggml-metal kernels from `Kernels/` (`Kernels/PROVENANCE.md`), compiled at run time: Xcode 27
    ships no Metal compiler, so `.metal` sources in a target would break builds. Their text is built into the code
    (`Package.swift`); the Mac app drops the copies SwiftPM still bundles. `MetalBackend` builds every pipeline
    and runs a smoke test in `init`, so the Metal-or-CPU choice made then holds.
  - The CPU backend (Accelerate) holds every weight as Float32, about four times the file (Small 1 GB, Turbo 3 GB): a
    fallback on the Mac only; the iPhone has none.
  - Parity with whisper.cpp includes its quirk of flash attention over key/value buffers padded to 256 rows with no
    mask: `WhisperModel(attentionPadding:)` defaults to 256; 1 is exact attention.
  - An audio stretch is at most 28 s (`WhisperTranscriber.longest`).
- **Parakeet**: NVIDIA Parakeet TDT 0.6B v3 in FluidInference's Core ML conversion (`ParakeetModel`: the files
  FluidAudio loads for v3 with the int8 `Encoder_v2`, pinned to one repository revision, about 630 MB), decoded by our
  own greedy TDT loop (`ParakeetTranscriber`); no FluidAudio code. Its encoder takes a fixed 15 s window, so stretches
  are cut at 14 s (`StretchRecognizer`). The first load compiles for the Neural Engine (several seconds, once).

## In the composer

On the Mac the microphone beside Send dictates one message: what it hears shows in the draft, a second click inserts
it, Return sends it and Escape cancels. Conversation mode, which goes on listening and reads replies aloud (Read replies
aloud, on by default), starts only when chosen by name: the microphone's right-click menu, or a tap of the voice key
(holding it dictates one message).

On the iPhone a tap on the microphone dictates and another stops it; nothing is sent. A stray tap costs nothing: the
microphone takes none for 0.6 s after it took Send's place (`CodeComposer.micGrace`), and a dictation that hears no words
and nothing as loud as speech for 8 s stops by itself (`DictationQuiet`). Conversation mode (`MobileVoiceConversation`)
starts from Dialog, beside "Listening…" while the microphone dictates: what was said so far goes along, and is sent
after a pause of 4 s unless more is said. Read Aloud, in a message's long press and its details, reads that
one message (`MobileMessageReader`), naming code blocks and tables instead of reading them; another message's takes
over, leaving the conversation stops it, and it hides while conversation mode reads. Both keep the phone from
auto-locking (`ScreenAwake`).

## Voice commands

A command starts with a wake word, "Dispatch" or "Captain" by default (user-editable in Settings › Features › Dictation;
`VoiceCommand.defaultWakeWords`). Wake words need two syllables: both recognizers drop or mishear a short word that
opens a sentence ("Dash", "Helm", "Deck", "Patch" all failed). Both also hear "tab two" as "tattoo"; the grammar maps
it. Replies read aloud are half-duplex: the microphone is muted while speaking (no echo cancellation). On the Mac they
are read in the best voice installed for the system's language (`VoiceConversation.voice`): a Premium one, else an
Enhanced one, the language's region first, unless the system's own voice is as good. The iPhone speaks in Settings ›
Chat › Voice (`SpeechVoice`): by default Spoken Content's voice, speed and pitch (`prefersAssistiveTechnologySettings`),
also the fallback when the chosen voice is deleted, or a voice by identifier. The iPhone never grants a permission by voice.
A failure ("Dispatch can't use the microphone…") shows where dictation was started, in the composer's footer or the
voice note over the window, until clicked or for 10 s on the Mac (`dictationErrorTimeout`); Settings keeps its own.

## Testing

`swift test` in `Packages/Dictation` and in `Packages/WhisperEngine`, on the Mac. Engine cases skip without their
models:

- `DISPATCH_WHISPER_MODELS`: a folder holding the Whisper model files (`ggml-small-q8_0.bin` for the speech tests).
- `DISPATCH_PARAKEET_MODELS`: a folder holding `parakeet-tdt-0.6b-v3/`.
- Apple's speech test follows the current system locale and skips unless it is English. On macOS 26+, it needs that
  locale's SpeechTranscriber or DictationTranscriber asset already installed. A model the system already has reads as
  merely supported until the process makes an asset installation request (a reservation), which the test makes
  without downloading. Older Macs need speech-recognition authorization and an available on-device recognizer.

The speech tests feed `say` recordings through `Dictation.input`. The Mac app's side is
`DispatchTests/DictationTests.swift`.

**Parity with whisper.cpp.** WhisperEngine matched whisper.cpp 1.9.5 on tiny f16, tiny q8_0 and small q8_0, on both
backends, at about its Metal speed. To repeat that check, build upstream whisper.cpp 1.9.5 as a package target beside
WhisperEngine and compare per decode step. whisper.cpp fills only the last token's logits for a batch, `whisper_n_len`
is the unpadded frame count, and `whisper_set_mel` injects a mel computed by us, so both sides start from the same
input. Language detection deliberately considers 100 language slots (slot 99 is "translate" on 51865-token models), as
whisper.cpp does.
