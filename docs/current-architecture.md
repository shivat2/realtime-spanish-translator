# Baseline architecture

This describes the Spanish checkpoint at `6141e9e`, before Milestone 1.

```mermaid
flowchart LR
    UI["React App"] -->|"Tauri start_listening"| Capture["WASAPI render loopback thread"]
    Capture -->|"32 PCM frames"| DG["Deepgram WebSocket task"]
    DG -->|"interim and final"| UI
    DG -->|"8 completed utterances"| Aggregate["300 ms debounce"]
    Aggregate -->|"8 pending turns"| Request["Logical question and request revision"]
    Request -->|"bounded text context"| OpenAI["Responses API SSE"]
    OpenAI -->|"section progress and final result"| UI
```

1. `src-tauri/src/main.rs::main` calls `lib.rs::run`, which registers `AppState` and Tauri commands. `src/main.tsx` mounts `App`. `App.refreshDevices` invokes `commands.rs::get_audio_devices`, and `audio/devices.rs::output_devices_on_com_thread` uses MMDevice to enumerate active render endpoints.
2. `App.start` invokes `commands.rs::start_listening`. That starts a native capture thread and three Tokio tasks. `audio/loopback.rs::run_loopback` initializes COM and shared-mode WASAPI on the selected endpoint, parses the mix format, decodes and downmixes packets, converts silence, resamples to 16 kHz, and emits 800-sample little-endian PCM16 frames. Capture pushes 1,600-byte frames with `try_send`.
3. `deepgram/client.rs::stream` opens the Nova-3 Spanish socket, multiplexes audio sends, incoming events, keepalive and a 100 ms fallback tick. `handle_message` emits the top interim/final alternative. `UtteranceAssembler` buffers final text and deduplicates its recent 24 segments by text. Provider boundaries or the fallback timer complete a segment and `send_completed` sends a UUID and completion timestamps.
4. `commands.rs::aggregate_remote_turns` groups nearby segments using `PendingRemoteTurn` and `flush_remote_turn`. `process_remote_turns` calls `begin_remote_request`, which uses `classify_continuation` to attach appropriate Spanish fragments within three seconds and cancels the prior active revision. It emits `utterance-complete` and starts generation as a separate Tokio task.
5. `process_request` snapshots up to three prior remote and two confirmed user turns. `openai/prompt.rs::input` selects relevant profile fields and describes Spanish response length and tone. `openai/client.rs::generate_streaming` sends text to Responses, decodes SSE with `SseDecoder`, and parses translation, key ideas and bilingual reply with `SectionStreamParser`. Current revisions can emit typed-in-TypeScript progress and commit a final result. Retryable failure gets one retry.
6. `src/hooks/useTauriEvents.ts::useTauriEvents` bridges listeners. `src/App.tsx` applies generation and revision guards and renders `TranscriptPanel`, `TranslationPanel`, `KeyIdeasPanel` and `ReplyPanel`. Manual regeneration launches another revision. `add_user_turn` records only explicit confirmations. `clear_conversation` advances a watch generation, clears conversation and invalidates pending responses. Persisted settings are local JSON.
