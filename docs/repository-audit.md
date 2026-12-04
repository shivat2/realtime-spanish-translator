# Repository audit

Baseline: branch `tech`, commit `6141e9e`. The checkout already contained a line-ending-only change to `src-tauri/Cargo.toml` and an untracked `openai/topic_context.rs`. The latter is an unwired Spanish profile classifier and is outside the compiled baseline. Local credentials were excluded from inspection.

| Subsystem | Disposition | Evidence and gaps |
| --- | --- | --- |
| Tauri 2, React, TypeScript, Vite, clipboard, icons and package layout | Reuse unchanged | `lib.rs::run`, `src/main.tsx`, Tauri configuration and capabilities already connect the native and web layers. Retain app identifier for local settings compatibility. The npm store dependency has no active integration. |
| Device enumeration and capture | Reuse with modifications | `audio/devices.rs` currently enumerates only render endpoints. `audio/loopback.rs::run_loopback` already owns a shared-mode COM audio client on a dedicated thread. Use the capture endpoint data flow and shared-mode flags for microphone input. |
| PCM transforms and diagnostic | Reuse unchanged | Float32 and PCM16/24/32 downmix, packet-local linear resampling, PCM16 encoding and explicit WAV test exist. Packet-local rounding can drift at fractional ratios. Test it with real non-48 kHz endpoints before changing the algorithm. |
| Deepgram streaming | Reuse with modifications | `deepgram/client.rs::stream` owns transport, retry, keepalive and endpointing. The request fixes Nova-3 and Spanish. Each source needs its own stream and transcript identity. Network writes and reads share a select loop, connect is not cancellation-aware, and text-only dedup can lose repeated speech. |
| Utterance and question coordination | Refactor | Spanish debounce and continuation heuristics are tested. They act on every remote turn and have no English intent detection. A logical question UUID exists internally, while emitted results carry revision and generation. |
| OpenAI HTTP and SSE | Reuse with modifications | `openai/client.rs::generate_streaming` handles streaming, cancellation, a timeout, and token/latency metrics. The active parser interprets four labeled text sections. The structured DTO has tests and is unused by the request path. HTTP client construction and response-specific options are coupled to generation. |
| Prompt and profile selection | Reuse Spanish path and build technical prompts | `openai/prompt.rs::relevant_context` is a bounded rules/keyword selector for manually entered facts. No embeddings, persisted index, source citations, or project documents are connected. |
| Conversation and session state | Refactor | Two bounded in-memory deques store remote and confirmed user turns. Remote history updates after successful generation, which loses questions when requests are canceled. Current clear and start revisions fence display results but audio events and some status emissions lack equivalent protection. |
| Configuration and credentials | Reuse settings, build credential storage | Rust reads environment variables and dotenv. React receives availability flags. Tauri saves settings JSON locally and migrates older known facts. There is no OS credential storage. |
| Screen, knowledge indexing and replay | Build from scratch | No capture picker, frame processor, OCR, SQLite, repository allowlist, opt-in session persistence, or replay. |
| Tests and benchmarks | Reuse with modifications | Rust unit tests cover conversions, assembly, continuation, cancellation, settings and SSE. Vitest covers Tauri listener cleanup. The benchmark binary sends a fixed Spanish prompt to two candidates and records provider latency and usage. |

### Conflicts and risks

- System loopback includes notifications and remote playback mixed on the selected render endpoint. Mic attribution can identify input provenance only. Speaker echo and multiple remote participants need separate validation.
- Capture uses a 32-frame queue and drops the incoming frame on overflow, contrary to the legacy oldest-drop target. Both utterance and aggregated-turn channels have capacity eight. The first drops new completions and the second awaits capacity.
- Start/Stop UI derives capture state from response and connection status, so processing or reconnecting can hide Stop while capture is running. WASAPI format is emitted when capture exits. Stop allows already finalized Spanish work to flush.
- Final transcripts and question text appear in default terminal logs. Provider errors and contact with external processors need tighter handling. Raw WAV is written only on explicit diagnostic use.
- Spanish assistant features should remain available in the existing application while technical functionality is enabled in its own mode.

See [baseline checks](testing.md), [current pipeline](current-architecture.md), and [migration order](migration-plan.md).
