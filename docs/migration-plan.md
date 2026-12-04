# Migration plan

`REQUIREMENTS.md` defines the target and Milestone 0. The following implementation milestones are derived from the audited dependencies.

| Milestone | Objective and files | Verification and acceptance | Risks |
| --- | --- | --- | --- |
| 0. Audit | Document the tracked app, local work and actual baseline in `docs/`. | Trace capture to rendered output and record builds, tests and runtime limits. | Unit tests alone cannot establish live behavior. |
| 1. Dual-source transcription | Reuse `audio/`, `deepgram/`, Tauri commands and React components. Add independent capture sessions and typed source events. | English system/microphone transcripts appear with source labels and visible capture controls. Exercise both sources, errors, Start/Stop and Spanish regression. | Acoustic bleed, device switching, duplex Bluetooth and independent reconnection. |
| 2. Technical questions and response streaming | Extend request state, add a source-aware technical conversation/question module and technical response path in `openai/`. Extend `App` with an English answer panel. | Deterministic question/continuation fixtures, stable question IDs, revision and cancellation tests, structured streaming and mixed-source replay fixtures. Keep live capture independent from generation. | Endpointed fragments, duplicate triggers, incomplete answers, and grounding personal claims. |
| 3. Local knowledge and credentials | Add SQLite migrations, explicit approved-path import, lexical and semantic ranking, source references, and Windows credential access. Extend settings and technical prompt. | Index/reindex fixtures, denied-file/symlink and traversal tests, retrieval quality checks and a Windows credential round trip. Provider keys stay in Rust. | Secret-bearing sources, path boundaries, embedding cost and stale indexes. |
| 4. Screen context | Add explicit Windows picker and Windows Graphics Capture, local differencing/OCR, and bounded context handoff to question routing. Extend capture controls and event types. | Picker cancellation, capture indicator, window close/device loss, known-image differencing/OCR, and explicit selective remote vision test. | GPU lifecycle, DPI, sensitive content and prompt injection. |
| 5. Sessions and evaluation | Add opt-in SQLite transcript/reply history, replay fixtures, metrics and deletion controls. Extend UI and `docs/testing.md` / `docs/performance.md`. | Offline replay, persistence opt-in/erasure tests, reproducible Windows/provider runs and packaged regression checks. | Retention, timing comparability and cost attribution. |

### Implementation boundaries

- Milestone 1 added `src-tauri/src/audio/session.rs` and reused device enumeration, PCM conversion and Deepgram transport. The native client publishes capture state, audio level and transcription events per source.
- Milestone 2 added `src-tauri/src/technical.rs`, `src-tauri/src/openai/technical.rs` and `src/components/TechnicalAnswerPanel.tsx`. It depends on the Milestone 1 completion queue and generation fence. It also refactors the existing OpenAI client into a shared SSE transport.
- The credential slice of Milestone 3 added `src-tauri/src/credentials.rs` and `src/components/CredentialSettings.tsx`. Implement the remaining index in a Rust knowledge module with SQLite migrations, explicit import commands and a Settings source picker. Add fixtures that prove secrets and paths outside selected roots are excluded before wiring retrieval to the Milestone 2 prompt.
- Milestone 4 adds a native screen capture and local processing module, Tauri commands for picker/start/stop, and a source indicator in React. It depends on the existing capture and question event scopes. Verify local-only processing before adding selective vision calls.
- Milestone 5 adds SQLite session migrations, opt-in persistence and an offline replay command. It depends on stable question IDs, source-attributed transcripts and the shared SQLite initialization.
