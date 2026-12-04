# Technical Call Assistant

Technical Call Assistant is a private Windows desktop companion for technical meetings and interviews where AI assistance is authorized. **Technical English** shows a live transcript with separate labels for the selected Windows output and optional microphone. **Spanish assistant** shows a live Spanish transcript, translates completed turns and suggests Spanish replies. Normal capture stays in memory, and the explicit WAV diagnostic writes a local test file.

## Prerequisites

- Node.js and npm (Node 20+ recommended)
- Rust stable with the `x86_64-pc-windows-msvc` toolchain
- Microsoft C++ Build Tools, including the MSVC x64/x86 compiler and a Windows SDK
- Microsoft Edge WebView2 Runtime (normally already installed on Windows 10/11)

The [test guide](docs/testing.md) records verified Windows builds and runtime checks.

## API keys

Create a Deepgram API key with live transcription access and an OpenAI API key from the OpenAI API dashboard. If you need a new `.env`, copy the example file and fill it in.

```powershell
Copy-Item .env.example .env
```

`DEEPGRAM_API_KEY` enables live transcription. `DEEPGRAM_MODEL` defaults to Nova-3. Set `OPENAI_API_KEY` to enable Spanish and technical replies, and set `OPENAI_MODEL` to override the Responses API model. Technical English also accepts `OPENAI_TECHNICAL_MODEL`, `OPENAI_TECHNICAL_FAST_MODEL`, and `OPENAI_TECHNICAL_REASONING_MODEL`. See [model precedence and latency measurements](docs/performance.md).

Rust reads the ignored local `.env` file. To store a configured key in Windows Credential Manager, open **Settings → Provider API keys** and click **Save** for that provider. Environment values take precedence while they are present. To switch to the stored copy, remove the entry from your local `.env` and process environment, then restart the app.

## Install, run, and build

```powershell
npm install
npm run tauri dev
```

For a packaged build:

```powershell
npm run tauri build
```

## Test Windows system-audio capture

1. Start a Spanish YouTube video or other clearly audible Spanish source.
2. Open the app and select the Windows output device actually playing that audio (speakers, headphones, or the current Bluetooth output).
3. Click **5-second WAV test**. It writes `loopback-diagnostic.wav` in the app data directory; play it and confirm it contains the system audio, not microphone input.
4. Click **Start listening**. Confirm the level meter moves, then confirm interim Spanish text appears.
5. Stop listening. The transcript stays visible. With both API keys configured, completed utterances should show an English translation and suggested reply.

System audio includes all sound from the selected output, including notifications. Deepgram receives audio for transcription. OpenAI receives transcript text for translations and replies.

To verify Technical English, select the mode and choose a microphone or leave it **Off**. Play English technical speech through the selected output and speak into the microphone. Use headphones to reduce playback leaking into the microphone. Check the separate meters and the **System** and **Microphone** labels. **Stop listening** stops both sources.

With OpenAI configured, select **Technical English** and enter a manual question or play an English question over the selected output. The answer streams Markdown as it arrives. The automatic source defaults to system audio, and can also be set to microphone or both. The answer panel includes cancellation, regeneration, and latency diagnostics.

## Troubleshooting

- **No audio level:** choose the endpoint shown in Windows Sound settings as currently playing audio. Headphones and speakers are distinct endpoints.
- **Bluetooth headset changed modes:** stop listening, refresh devices, select the newly active Bluetooth output, and start again.
- **Device disappeared:** reconnect or select the replacement endpoint after Windows changes audio devices.
- **Deepgram authentication/network error:** verify `DEEPGRAM_API_KEY`, restart the app after editing `.env`, and check network access.
- **OpenAI authentication/rate error:** verify `OPENAI_API_KEY` and `OPENAI_MODEL`; transcription will continue even if reply generation fails.
- **Window will not start:** install Microsoft C++ Build Tools/Windows SDK and WebView2 Runtime, then reopen the terminal.
- **Windows privacy/security prompt:** accept relevant Windows prompts and make sure the selected render device is active. WASAPI loopback does not require Stereo Mix, VB-CABLE, or microphone capture.

## Keyboard shortcuts

- `Ctrl+Enter` — regenerate
- `Ctrl+Shift+C` — copy the suggested Spanish reply
- `Ctrl+Shift+R` — regenerate
- `Escape` — close settings
