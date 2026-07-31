# Spanish Call Assistant

Spanish Call Assistant is a private Windows desktop companion for calls. It captures **all audio playing through a selected Windows output device** using WASAPI loopback, shows a live Spanish transcript, translates completed utterances, and suggests a concise Spanish reply. It does not record audio during normal operation; the optional WAV diagnostic exists only to verify loopback capture.

## Prerequisites

- Node.js and npm (Node 20+ recommended)
- Rust stable with the `x86_64-pc-windows-msvc` toolchain
- Microsoft C++ Build Tools, including the MSVC x64/x86 compiler and a Windows SDK
- Microsoft Edge WebView2 Runtime (normally already installed on Windows 10/11)

This machine has Node.js, npm, and Rust MSVC installed. The initial audit did not find an active `cl.exe` compiler or the WebView2 Runtime registry entry, so install/repair the last two before running the desktop window if necessary.

## API keys

Create a Deepgram API key from the Deepgram console with live transcription access, and an OpenAI API key from the OpenAI API dashboard. Copy the example file locally and fill it in:

```powershell
Copy-Item .env.example .env
```

`DEEPGRAM_API_KEY` is required to start live transcription. `OPENAI_API_KEY` is required to translate and generate replies. `OPENAI_MODEL` defaults in the example to `gpt-5.6-luna`, a current low-latency model choice; you can change it to any compatible Responses API model. `.env` is ignored by Git and is read only by Rust.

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

The first version deliberately captures all audio from the selected output endpoint, including application sounds and notifications; it does not isolate Zoom yet.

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
