# Implementation status

| Milestone | Status | Evidence |
| --- | --- | --- |
| 0. Audit | Implemented and verified | [Audit](repository-audit.md), [baseline pipeline](current-architecture.md), [migration plan](migration-plan.md), and [verification](testing.md). Baseline desktop launched and found three render endpoints. Its release executable built, then packaging failed on the missing bundle icon configuration. |
| 1. Dual-source transcription | Implemented and manually verified | The user confirmed live system and microphone transcription in Technical English. Automated coverage includes source attribution and stale capture events. |
| 2. Technical responses, streaming and speech reliability | Implemented and live-verified | The user reported successful system-audio merges at 5.81 s and 11.68 s, independent replacement of an abandoned fragment, and immediate commitment of complete questions. All four recorded generations completed without retries or interruptions. [Windows evidence](testing.md#windows-replay-for-paused-question-assembly) |
| 3. Local knowledge and credentials | Keyword-only injection and fragment assembly verified live. Measurement excerpt repair awaits live model validation | The latest system-audio replay passed four of five questions. The latency clause in the selected repository excerpt was cut before prompt construction. The repair preserves the verbatim measurement through request serialization in localhost tests. [Diagnosis](performance.md#repository-measurement-truncation) |
| 4. Screen context | Not started | Explicit Windows picker, capture, local frame differencing and OCR. |
| 5. Sessions and evaluation | Not started | Opt-in persistence, replay and performance evaluation. |

The worktree originally contained a line-ending-only Cargo manifest change and the unwired `src-tauri/src/openai/topic_context.rs`. The manifest now also enables Windows Credential Manager. The untracked source remains unwired.

The paused-question gate for starting knowledge-base work was cleared by the user-reported system-audio replay. For the four live generations, the average final-transcript-to-commitment duration was about 2.21 ms and the median estimated speech-to-first-emitted-text duration was about 2.24 s. These are small-sample observations. The 15-second unfinished-question and 4-second committed-question extension settings remain independent.

The paused-question checkpoint passed 79 Rust tests and five frontend tests, plus formatting, `cargo check`, Clippy and the frontend production build. The opt-in Windows credential test was skipped and Clippy reported five existing warnings. The Windows app launched and enumerated three outputs and two microphones.

The original knowledge-base checkpoint passed 93 Rust tests and six frontend tests. The opt-in timing benchmark measured 13.05 ms keyword and 40.54 ms hybrid p95 on a 500-document synthetic collection. The user subsequently verified native imports of a five-chunk Markdown file and a four-chunk resume, with zero reported errors or skips. The Project Meridian question failed to ground both in an existing capture and after a restart. The native replay for this targeted repair uses keyword search only. [Windows verification](testing.md#project-meridian-live-replay)

The previous repair passed 97 Rust tests and six frontend tests. The subsequent Windows replay confirmed keyword-only context injection on system audio and correctly reported 18,420 tasks per second across eight workers. It also exposed a 923.5 ms split that dropped the Meridian prefix and an incorrect answer to the scheduling-latency follow-up. A read-only check verified the original `ProjectMeridian.md` and its indexed Performance chunk both report 7.3 milliseconds p95 in the same synthetic benchmark.

The fragment and evidence checkpoint passed 100 Rust tests and six frontend tests. The Windows startup smoke check enumerated two outputs and one microphone. The subsequent system-audio replay verified fragment assembly, throughput, scoped uncertainty for an unknown database, and a general question without private sources. The scheduling-latency follow-up failed, and the throughput answer also volunteered an unsupported claim that latency was unavailable.

The measurement repair checked the live Windows SQLite index read-only. The original file, chunk 12 and its FTS row contain both benchmark measurements. The repository excerpt policy retained 98 of 147 chunk-body bytes and lost the latency clause before budgeting. The prior benchmark request fixture exercised a standalone file. Repository measurement requests now preserve the complete requested sentence within the existing caps and provide a source-scoped metric hint. The request-boundary audit can compare evidence bytes and hashes with context selection under opt-in diagnostics. The database and model selection remain as configured. **Screen context remains gated on a passing live grounding replay.** [Minimal Windows replay](testing.md#windows-measurement-grounding-replay)

The measurement checkpoint passed 103 Rust and six frontend tests, formatting, `cargo check`, `cargo clippy --all-targets` with five existing warnings, and the frontend production build. The retrieval benchmark ran separately and measured 8.96 ms keyword p95 and 39.26 ms hybrid p95. The opt-in Windows Credential Manager test remains skipped. [Benchmark details](performance.md#repository-measurement-truncation)

### Checkpoint files

| Area | Files |
| --- | --- |
| Audit and migration | `docs/repository-audit.md`, `docs/current-architecture.md`, `docs/migration-plan.md`, `docs/architecture.md`, `docs/decisions.md`, `docs/testing.md`, `docs/performance.md`, `docs/implementation-status.md` |
| Audio and transcription | `src-tauri/src/audio/{devices,loopback,mod,session}.rs`, `src-tauri/src/deepgram/{client,messages}.rs`. The reliability changes use the WASAPI packet clock, 20 ms technical frames, provider word offsets, and explicit boundary reasons. |
| Session, responses and credentials | `src-tauri/src/{app_state,commands,credentials,lib,technical}.rs`, `src-tauri/src/technical/{question,continuation}.rs`, `src-tauri/src/openai/{client,mod,models,prompt,technical}.rs`. The streaming worker owns lifecycle diagnostics and the provider reader categorizes terminal events. |
| Frontend and tests | `src/{App,App.test}.tsx`, `src/{styles.css,types.ts}`, `src/hooks/useTauriEvents.ts`, `src/components/{AudioDeviceSelector,CredentialSettings,Header,SettingsPanel,TechnicalAnswerPanel,TechnicalMarkdown,TranscriptPanel}.tsx` |
| Knowledge base | `src-tauri/src/knowledge/{mod,schema,store,ingest,embeddings,retrieve,benchmark,commands,tests}.rs`, `src-tauri/src/technical/knowledge_tests.rs`, `src/components/KnowledgeBase.tsx`. The Rust modules own native picking, migrations, indexing, ranking, bounded excerpts, consent and cancellation. |
| Setup and bundle | `.env.example`, `README.md`, `index.html`, `src-tauri/{Cargo.toml,tauri.conf.json}`, `package.json`, `package-lock.json`, `vite.config.ts` |

### Known limitations

- Attribution identifies the source endpoint. Speaker playback leaking into the microphone can appear under both labels. Use headphones for the first live check.
- Technical question detection and intent routing use deterministic English heuristics. Ambiguous phrases or speech recognition variants may stay separate. A continuation needs a completed boundary before the pending deadline and cannot bridge capture or connection changes. The deadline only renews on a compatible merge. Capture remains usable when OpenAI is unavailable.
- Partial Markdown and math may change formatting when their delimiters arrive. The panel keeps the existing answer prefix upon cancellation or a provider failure.
- The speech-end estimate uses PCM packet timestamps and provider word offsets. Packet-read time is the fallback clock. Last-word send-to-final includes network and endpointing, and does not isolate provider processing. Cross-clock IPC and DOM estimates include uncertainty.
- Continuation strips exact replay and overlap. The model can still restate an idea in different wording. Long answers can hit the configured output budget or provider timeout.
- The app retains the latest answer onscreen. Technical context is bounded in memory and cleared on Stop, Clear or mode change. The retained transcript stays visible after Stop.
- Backpressure keeps capture and generation independent. On saturation, the incoming frame or completed utterance is dropped. During Deepgram reconnect backoff, audio is discarded to keep the resumed transcript current.
- Knowledge import extracts text PDFs and UTF-8 files. Image-only PDFs need local OCR in a separate future feature. Repository scans are capped and reimporting never deletes missing files from the library, so remove deleted or newly excluded files explicitly.
- Automatic grounding uses local named-reference evidence, personal cues and recent question context. Ambiguous aliases and titles without naming cues can still require the full project name. Local preview can show broader matches than the answers are authorized to transmit. Prefetch is deferred so provisional speech stays outside optional embedding requests.
- The measurement excerpt heuristic handles prose in an individual chunk. Measurements split across chunks, stored in unrecognized formats, or exceeding the excerpt and remaining context caps can still require an explicit follow-up or a broader authorized selection. Live model interpretation awaits the measurement replay.
