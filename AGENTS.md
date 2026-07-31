# Repository Instructions

## Product specification

The complete implementation specification is in `docs/REQUIREMENTS.md`.

Before planning or modifying code:

1. Read `docs/REQUIREMENTS.md` completely.
2. Follow its required implementation order.
3. Do not stop after planning or scaffolding.
4. Verify changes with the documented build and test commands.
5. Clearly distinguish compiled functionality from behavior that still needs
   manual Windows testing.

## Working rules

- Use Tauri 2, React, TypeScript, and Rust.
- Use WASAPI loopback, never microphone-only capture.
- Keep API keys entirely on the Rust side.
- Do not use Docker or add a separate hosted backend.
- Do not commit `.env`.
- Run `cargo fmt`, `cargo check`, `cargo test`, and `npm run build`.