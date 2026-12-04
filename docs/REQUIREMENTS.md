# Milestone 0: Repository Audit and Technical Copilot Migration Planning

You are a senior systems engineer specializing in Rust, Windows desktop applications, real-time audio processing, asynchronous systems, and LLM-powered applications.

We are extending an existing Spanish interview assistant into a general-purpose technical conversation copilot for Windows. It will support technical meetings, mock interviews, and interviews where AI assistance is authorized.

## Project requirements

- Preserve and reuse existing working infrastructure wherever practical.
- Support system audio and microphone capture as independent streams.
- Support English transcription with technical vocabulary.
- Maintain multi-turn conversation context.
- Support technical concepts, mathematical derivations, coding, system design, resume discussions, behavioral questions, and debugging.
- Support continuous screen context using Windows Graphics Capture, local frame differencing, OCR, and selective multimodal analysis.
- Support personalized knowledge retrieval from resumes, source repositories, project documentation, and job descriptions.
- Balance response latency, answer quality, and API cost.
- Stream structured responses.
- Implement explicit capture permissions, visible capture indicators, secure credential storage, and local-first data management.

## Scope of this milestone

Do not implement the new application yet.

Inspect the entire existing repository and establish an accurate understanding of its architecture, dependencies, implementation status, and reusable components.

### Task 1: Repository inspection

Identify:

- Existing frontend and backend frameworks.
- Application entry points.
- Audio capture implementation.
- Audio formats and buffering.
- Deepgram connection and transcription handling.
- Question detection and endpointing.
- OpenAI integration.
- Prompt construction.
- Semantic retrieval or answer matching.
- Streaming response implementation.
- Cancellation and stale-response handling.
- Existing configuration and credential storage.
- Existing tests and benchmarking infrastructure.

Trace the complete execution path from audio capture to rendered response. Reference exact source files and functions.

### Task 2: Baseline verification

Run the existing build and test commands where the environment permits.

Record all successful commands, failures, warnings, missing dependencies, and environment limitations.

Do not claim that a test or build succeeded unless it was actually executed successfully.

Inspect existing latency instrumentation. If there are no reliable measurements, describe what would need to be instrumented rather than inventing benchmark results.

### Task 3: Reusability analysis

Classify every significant subsystem as:

- Reuse unchanged.
- Reuse with modifications.
- Refactor.
- Replace.
- Build from scratch.

Explain each decision using evidence from the existing implementation.

Avoid unnecessary rewrites and speculative abstractions.

### Task 4: Architecture gap analysis

Determine what is missing to support:

- Dual-stream audio.
- Speaker attribution.
- Typed asynchronous events.
- Multi-turn conversation state.
- Question IDs and revision tracking.
- Hybrid knowledge retrieval.
- Intent-based response routing.
- Continuous screen processing.
- Structured streaming responses.
- Session replay and performance evaluation.

Identify architectural risks, concurrency issues, and dependencies between these subsystems.

### Task 5: Migration plan

Produce an incremental migration plan that preserves the working original application.

For each proposed milestone, specify:

- Objective.
- Existing files affected.
- New files required.
- Implementation dependencies.
- Test strategy.
- Acceptance criteria.
- Risks and unresolved decisions.

Do not assume the proposed target architecture is automatically better than the existing implementation. Recommend changes based on the actual repository.

## Required deliverables

Create:

1. `docs/repository-audit.md`
2. `docs/current-architecture.md`
3. `docs/migration-plan.md`

Include Mermaid architecture diagrams where useful.

Conclude with a concise summary of what currently works, what can be reused, the largest technical risks, and the recommended first implementation milestone.

## Constraints

- Do not delete or overwrite working application functionality.
- Do not expose API keys or other secrets.
- Do not add screen capture or recording functionality without explicit user controls.
- Do not perform broad dependency upgrades.
- Do not implement later milestones.
- Clearly distinguish verified findings from assumptions.
- Stop after completing the audit and migration documentation.