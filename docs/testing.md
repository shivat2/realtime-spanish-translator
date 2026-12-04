# Testing

## Baseline on Windows

- `cargo fmt --check` and `cargo check --locked` passed in `src-tauri`.
- `cargo test --locked` passed all 44 Rust unit tests.
- `npm run build` initially failed with `spawn EPERM` starting esbuild inside the sandbox. The approved run passed. `npm test` passed one test.
- `npm run tauri dev` launched the debug executable and WebView requests enumerated three active render endpoints.
- Baseline `npm run tauri build` built the release executable. MSI packaging failed with `Couldn't find a .ico icon`. Adding the tracked icon to the Tauri bundle configuration fixed MSI and NSIS packaging in the Milestone 1 build.
- Live audio/provider behavior and performance are pending direct runtime verification.

## Migration checkpoints

- Milestone 1 passed 47 Rust and two frontend tests. `npm run tauri dev` launched and enumerated three outputs and two microphones. `npm run tauri build` produced both Windows installer formats.
- Milestone 2 passed 53 Rust and two frontend tests. The tests cover speaker provenance, revision replacement, context bounds, structured answer JSON and partial summaries. The frontend integration test mocks Tauri and providers.

## Last migration checkpoint

- `cargo fmt`, `cargo fmt --check` and `cargo check --locked` passed.
- `cargo test --locked` passed 54 tests and skipped the opt-in credential integration test. A separate explicit run of `cargo test --locked credential_manager_round_trip -- --ignored` passed create, read, rotate, remove and read-after-removal with a disposable Windows credential.
- `cargo clippy --locked --all-targets` exited successfully. It reports existing warnings for the Spanish generation signature, two enum defaults and two test literals.
- `npm run build` and `npm test` passed. The frontend suite now has three tests.
- `npm run tauri dev -- --no-watch` launched the current executable and enumerated three output and two input devices. The dev process was stopped after verification.
- The final `npm run tauri build` succeeded and produced `Technical Call Assistant_0.1.0_x64_en-US.msi` and `Technical Call Assistant_0.1.0_x64-setup.exe` in `src-tauri/target/release/bundle/`. Installer execution and live provider tests remain manual.
- `git diff --check` passed. Git reports line-ending conversion notices for some Windows worktree files.

## Manual verification

1. Run `npm run tauri dev` on Windows. Use consenting or prerecorded test audio and configure the providers in the local `.env` per the README.
2. In Spanish mode play Spanish audio on the selected output. Check the meter, interim/final transcript, translation and reply, regenerate and confirm a reply, then clear. Stop during generation and during a reconnect. Check the optional WAV diagnostic independently.
3. In Technical English mode select the matching output and a microphone. Use headphones, play an English software discussion, and speak a different phrase using technical vocabulary. Confirm the correct source labels for interim/final text and independent meters. Repeat with the microphone disabled.
4. With both sources active, disconnect the microphone and verify the output continues. Clear and verify new speech appears. Stop and confirm meters reset. Start again and confirm events from the previous run stay out of the new session.
5. Use the technical streaming scenarios below to check the revised answer path.
6. Open Settings and save a currently configured key to Windows. Remove it from the process environment and local `.env`, restart the app, and check that Settings reports the key as available from Windows. Use the Settings removal control to remove the stored copy when desired. To verify only the native storage path with a synthetic value, run `cargo test --locked credential_manager_round_trip -- --ignored` from `src-tauri`.

## Technical streaming on Windows

Start with `npm run tauri dev` and select **Technical English**. Open **Latency diagnostics** below an answer to compare request, streaming and rendering timings. Use headphones for the audio tests.

1. **Manual.** Leave listening stopped. Type `What is a neural network?` under **Manual question** and click **Ask**. Watch the detected question and **Generating…** appear, then watch text and bullets grow while the status is **Streaming…**. After **Complete**, record commit-to-first-content and model first-text time. Click **Regenerate** to exercise a new attempt of the same question.
2. **System audio.** Choose **System audio** as the automatic question source, select the output device and click **Start listening**. Play a prerecorded reading of `What is a neural network?` over that device. Check the System transcript, question, incremental answer and audio timing rows.
3. **Microphone.** Stop listening, select a microphone and choose **Microphone** under automatic question source. Start listening and speak `What is a neural network?`. Confirm the local transcript triggers an answer. Play a different question through the output and confirm that system audio is transcribed without triggering. Repeat with **Both** to check that each source can trigger.
4. **Follow-up.** On the selected automatic source, ask the baseline question followed within four seconds by `And how does it learn?`. Confirm the displayed question is extended and its revised answer replaces the previous one. Try separating `What is a` and `neural network?` with a short pause to check fragment joining.
5. **Complex.** Ask `Design a notification system for ten million users. Explain retries, idempotency, and tradeoffs.` Verify an immediate direct answer followed by design details. Ask `Implement binary search in Python and explain its edge cases.` Verify code highlighting and scroll up while the answer grows.
6. **Math.** Ask `Derive the gradient of a sigmoid neuron under binary cross entropy. Use an inline expression and a displayed equation.` Verify formatted formulas after their closing delimiters arrive. Keep the panel open while the incomplete equation streams.
7. **Cancellation.** Ask the complex question. Click **Cancel answer** while text is still arriving. Confirm the status changes to **Canceled** and the existing prefix stops growing. With audio active, verify transcription continues.
8. **Supersession.** Start the complex question again, then submit `What is a neural network?` before it finishes. Verify that only the second question's text appears under its heading. Repeat via system audio, then use **Clear** during another stream to check the display generation fence.

For comparative timings, repeat the baseline manual and system tests against the same model using the same device. Record the sample count, separate cold starts, and compare one timing or model setting at a time. Manual tests isolate the model and rendering path. Audio tests include speech endpointing and transcription.

The user verified dual transcription and live progressive technical Markdown, math, and code before the reliability changes. The automated partial-rendering checks use a localhost HTTP stream in Rust and a delayed mock provider through the React event listener. The updated reliability path still requires the live-provider checks above.

## Streaming checkpoint verification

- `cargo fmt`, `cargo fmt --check`, `cargo check`, and `cargo test` passed. Rust ran 59 passing tests and skipped the opt-in Credential Manager test.
- `cargo clippy --all-targets` exited successfully with five existing warnings for Spanish code and its fixtures.
- `npm test` passed five tests. The delayed provider fixture checks partial answer text, alternate LaTeX delimiters, display math, and highlighted Python before completion. Tests also cover cancellation, regeneration, stale generations and an error after partial output.
- `npm run build` passed. The Markdown, math, and highlighting chunks are separate from the app entry chunk. `npm audit --omit=dev` reported zero production dependency advisories.
- `npm run tauri dev -- --no-watch` launched the revised backend and found three output devices and two microphones. The smoke test stopped after startup and device enumeration.
- The final `npm run tauri build` produced x64 MSI and NSIS installers under `src-tauri/target/release/bundle/`.
- `git diff --check` passed with Windows line-ending conversion notices.

## Speech and answer reliability benchmark

Use Windows PowerShell and an English Windows speech voice. Configure Deepgram and OpenAI as in the README. Keep the same Windows device, voice, Deepgram and OpenAI model, and technical answer depth for a baseline and a comparison.

1. Start the app with `$env:RUST_LOG = 'info,spanish_call_assistant_lib::deepgram::client=debug'; npm run tauri dev`. In **Technical English**, select the output endpoint used by Windows playback. Select **System audio** as the question source, then start listening. Verify the terminal's accepted connection log names the source and the effective `sent_endpointing_ms`, `sent_utterance_end_ms`, sample rate and frame size.
2. In another Windows PowerShell terminal, play the following synthetic fixture. Each playback is one continuous waveform, including its configured pauses. Use headphones to make the audio source unambiguous. This loop is an opt-in live run and will submit questions through the app while it is listening.

   ```powershell
   Add-Type -AssemblyName System.Speech
   $benchSynth = New-Object System.Speech.Synthesis.SpeechSynthesizer
   $benchVoice = $benchSynth.GetInstalledVoices() | Where-Object {
     $_.Enabled -and $_.VoiceInfo.Culture.TwoLetterISOLanguageName -eq 'en'
   } | Select-Object -First 1
   if (!$benchVoice) { throw 'Install an English Windows speech voice.' }
   $benchSynth.SelectVoice($benchVoice.VoiceInfo.Name)
   $benchCulture = $benchVoice.VoiceInfo.Culture.Name
   $benchCases = @(
     'What is a neural network?',
     'Explain how distributed data<break time="450ms"/> parallel training works across GPUs.',
     'Implement an LRU cache<break time="600ms"/> in Python with constant time operations?'
   )
   try {
     for ($benchRun = 0; $benchRun -lt 30; $benchRun++) {
       $benchText = $benchCases[$benchRun % $benchCases.Count]
       $benchWave = New-Object System.IO.MemoryStream
       $benchPlayer = New-Object System.Media.SoundPlayer
       try {
         $benchSynth.SetOutputToWaveStream($benchWave)
         $benchSynth.SpeakSsml('<speak version="1.0" xmlns="http://www.w3.org/2001/10/synthesis" xml:lang="' +
           $benchCulture + '">' + $benchText + '<break time="1200ms"/></speak>')
         $benchSynth.SetOutputToNull()
         $benchWave.Position = 0
         $benchPlayer.Stream = $benchWave
         Write-Output ('Fixture {0:D2} case {1} {2:o}' -f ($benchRun + 1), ($benchRun % $benchCases.Count + 1), [DateTime]::Now)
         $benchPlayer.PlaySync()
         Start-Sleep -Seconds 22
       } finally {
         $benchPlayer.Dispose()
         $benchWave.Dispose()
       }
     }
   } finally {
     $benchSynth.Dispose()
   }
   ```

3. For each fixture, record its expected text, committed question, boundary reason, segment IDs, generation ID, local frame age, queue residence, resampling and WebSocket send times, last-word frame sent to final, speech-end-to-final estimate, final-to-commit, model first-text, estimated speech-to-first-content, and terminal reason. Correlate the app's **Latency diagnostics** and terminal records by generation ID. A prematurely generated answer counts even if a later revision corrects it. Record dropped or missed questions instead of excluding them silently.
4. Report the count of premature commits, exact reconstructions after normalizing whitespace and punctuation, and incomplete responses over all scheduled attempts. Separate completed, interrupted, intentionally cancelled and superseded generations. For a p50 or p95 claim about a specific condition, collect 30 or more comparable attempts for that condition. For example, restrict `$benchCases` to one question for 30 simple-question latency measurements. Report measured Rust intervals separately from speech/IPC estimates, and disclose the sample count and any excluded warm-ups. Use the same model and depth for both comparisons if evaluating speech latency.
5. To inspect assembly locally, restart with `$env:TECHNICAL_ASSEMBLY_DEBUG = '1'` before launching and use synthetic speech. Unset it before normal use. With the app running, separately test stopping or clearing mid-answer, a question extending an active response, and provider loss after partial text. Verify there is one terminal lifecycle record per generation and that a superseded generation cannot change the current display.
6. To exercise recovery, use a disposable run with `$env:OPENAI_TECHNICAL_CODING_TOKENS = '256'`, then ask the LRU implementation question. If the provider reports output exhaustion after text, confirm the output limit and token usage in diagnostics and use **Continue Answer**. Check that it appends to the existing Markdown and that older chunks are rejected. A very low budget can be spent entirely on reasoning, leaving no visible content. Use **Regenerate** or restore the normal budget in that case. Restore the environment override after the test. The deterministic Rust fixture guarantees the partial-exhaustion path independently of provider variability.

### Reliability checkpoint verification

- `cargo fmt`, `cargo check`, `cargo test`, and `cargo clippy --all-targets` completed successfully. Rust reported 73 passed and one ignored opt-in credential test. Clippy reported five existing warnings.
- `npm test` passed five tests, including progressive rendering and continued output with stale deltas rejected. `npm run build` passed. Vitest and Vite required the approved environment because the sandbox prevented esbuild from spawning.
- `npm run tauri dev -- --no-watch` launched the revised Windows application and enumerated three outputs and two microphones. The app was stopped after startup verification.
- `npm run tauri build` completed and produced both x64 MSI and NSIS installers in `src-tauri/target/release/bundle/`.
- The Windows speech fixture was generated in memory with the installed English voice. The distributed-training fixture contained 303,170 WAV bytes. It was not played through Deepgram or submitted to OpenAI during this verification.

## Windows replay for paused question assembly

1. Set the Windows default playback device to the headphones or output being tested. With Deepgram and OpenAI configured, run `$env:RUST_LOG = 'info'; npm run tauri dev` from the repository root. For synthetic fixtures you can also set `$env:TECHNICAL_ASSEMBLY_DEBUG = '1'` before launch to include assembled text in the local terminal.
2. Select **Technical English**, select the same Windows output under **System audio**, leave the microphone off, and select **System audio** under **Automatic question source**. In **Settings**, check **Keep an incomplete question for (ms)** is `15000`. Save and select **Start listening**.
3. In a second Windows PowerShell window, play the paused question through the Windows default output. Use an installed English Windows voice.

   ```powershell
   Add-Type -AssemblyName System.Speech
   $pauseSynth = New-Object System.Speech.Synthesis.SpeechSynthesizer
   try {
     $pauseVoice = $pauseSynth.GetInstalledVoices() | Where-Object {
       $_.Enabled -and $_.VoiceInfo.Culture.TwoLetterISOLanguageName -eq 'en'
     } | Select-Object -First 1
     if (!$pauseVoice) { throw 'Install an English Windows speech voice.' }
     $pauseSynth.SelectVoice($pauseVoice.VoiceInfo.Name)
     $pauseSynth.SetOutputToDefaultAudioDevice()
     $pauseSynth.Speak('Explain how distributed data')
     Start-Sleep -Milliseconds 5750
     $pauseSynth.Speak('parallel training works.')
   } finally {
     $pauseSynth.Dispose()
   }
   ```

4. Confirm the first turn produces `created` / `incomplete_question` and no new answer. Confirm the next compatible turn produces `merge_accepted` and `decision="assembled_fragments"`. The question header should contain `Explain how distributed data parallel training works.` with both utterance IDs, unique segment IDs, and the same source and connection. Check **Latency diagnostics** and the terminal for one `Technical generation started` and one terminal outcome for that question. Markdown should begin streaming under the full question. The boundary gap includes speech duration and endpoint timing, so use the actual `pending_age_ms` from the terminal for the comparison. Repeat with `8000` in the sleep command.
5. Play the first fragment again, wait six seconds, then play `What is a neural network?` in place of the tail. Verify the pending question is replaced and the neural-network question commits on its own boundary. Repeat with only the original tail after a 17-second pause and verify `retention_elapsed` and no new answer. To check **Clear**, repeat the first fragment and click **Clear** before playing the tail. Verify the fragment cannot attach to pre-Clear speech. Finally replay `Implement an LRU cache` and, within four seconds of the first boundary, `in Python with constant time operations?`. If the first generation started, verify that the complete question has the same ID with a higher revision and the old generation stops updating the display.
6. Select **Stop listening** after testing and unset optional transcript logging with `Remove-Item Env:TECHNICAL_ASSEMBLY_DEBUG -ErrorAction SilentlyContinue` in the launch shell.

The deterministic Rust replay injects finalized utterance events at 300 ms, 1 s, 3 s, 5.75 s, 8 s and 12 s boundary gaps for both SpeechFinal and LocalSilenceTimeout. Each case asserts no request for the first fragment and one immediate request containing the exact full text and two distinct utterance and segment IDs. Other cases cover three boundaries across 16 s, overlap, duplicate delivery, source isolation, unrelated context, immediate independent and contextual questions, expiration, reconnection and display/capture resets. The replay exercises the worker that passes requests to generation. It has no live audio or provider network dependency.

The targeted checkpoint passed `cargo fmt`, `cargo fmt --check`, `cargo check`, `cargo test`, `cargo clippy --all-targets`, `npm test`, `npm run build` and `git diff --check`. Rust reported 79 passed and one ignored opt-in credential test. Clippy reported five existing warnings. All five frontend tests passed. The sandbox blocked esbuild on the final verification attempt, and the authorized rerun succeeded. `npm run tauri dev -- --no-watch` launched the revised app and found three output devices and two microphones. The smoke test ended by interrupt after enumeration.

The user subsequently verified the paused-question fix using live Windows system audio. Compatible continuations merged at 5.81 s and 11.68 s. An independent question replaced an abandoned fragment, and normal complete questions committed immediately. All four recorded live generations completed without retries or interruptions. The observed mean final-to-commitment duration was about 2.21 ms and the median estimated speech-to-first-emitted-text duration was about 2.24 s. This cleared the knowledge-base gate.

## Knowledge retrieval evaluation

Run from `src-tauri`.

```powershell
cargo test retrieval_fixture_reports_keyword_and_hybrid_recall_and_mrr -- --nocapture
cargo test retrieval_benchmark -- --ignored --nocapture
```

The evaluation uses four synthetic indexed sources and three relevant questions with one labeled expected source each. It reports recall@3 and mean reciprocal rank at 3 for keyword and hybrid search and checks three general questions should bypass personal retrieval. The test supplies deterministic embeddings. The timing fixture indexes 500 synthetic documents with a single chunk each, then runs 45 queries per mode in the debug test binary. Its cosine scan uses 1,536-dimensional synthetic vectors. Report this local timing separately from live embeddings API latency and from real-library relevance.

The Windows run returned the expected source first for all three labeled questions in both modes, yielding recall@3 and mean reciprocal rank at 3 of 1.00. The timing run measured 4.65 ms p50 and 13.05 ms p95 for keyword search, and 32.27 ms p50 and 40.54 ms p95 for hybrid search with local vectors.

The remaining tests use temporary databases and synthetic sources. They exercise a v1 migration, text PDF extraction with page locators, ignore and credential filters, hash-based skipping across database opens, transaction rollback, deletion, model-scoped embedding caches, hybrid ranking, collection and document filters, context budgeting, conflicts, provenance, cancellation and provider failure. The prompt test verifies imported instructions remain user-role data. The frontend fixture verifies explicit consent and rejects stale source references while allowing live text deltas.

`cargo fmt`, `cargo check`, `cargo test`, `cargo clippy --all-targets`, `npm test` and `npm run build` passed. The Rust suite reported 93 passed and two ignored by default. The timing benchmark was then run explicitly and passed. The disposable Credential Manager test remained skipped. Clippy reported five existing warnings. Six frontend tests passed. `npm run tauri dev -- --no-watch` launched the Windows app, which enumerated three outputs and two microphones. The app was stopped after startup verification. The native picker and live OpenAI checks are covered by the manual procedure below.

## Windows knowledge-base verification

1. Run `npm run tauri dev`. Open **Knowledge Base** and create a collection named **Synthetic engineering**. Keep embedding and answer sharing unchecked. The local UI and keyword tests work without a provider key.
2. Create local fixtures in a new temporary directory in a second Windows PowerShell window. Paste the reported path into the file or folder picker.

   ```powershell
   $kbFixture = Join-Path ([IO.Path]::GetTempPath()) ('technical-kb-' + [guid]::NewGuid())
   New-Item -ItemType Directory -Path $kbFixture | Out-Null
   Set-Content (Join-Path $kbFixture 'flux.md') "# Flux architecture`nFlux uses quorum replication and replays its log after a split."
   Set-Content (Join-Path $kbFixture 'skip.md') 'This synthetic document is excluded by the ignore rule.'
   Set-Content (Join-Path $kbFixture '.gitignore') 'skip.md'
   $kbFixture
   ```

3. Set **Import into** to **Synthetic engineering**. Use **Import repository or folder** and pick the fixture directory. Confirm `flux.md` appears with source lines, `skip.md` stays excluded, and no embedding request appears in the terminal. Repeat the same import and confirm it reports an unchanged document. Inspect the document, add it to another collection, and verify collection-specific previews. Paste a synthetic job description through the text form. Import a text-based PDF resume fixture through **Import files** and confirm page references in **Documents**.
4. Add a project named **Flux**, then a verified **Architecture** fact with status **Completed**, a label of **Replication**, the value `Flux uses quorum replication.`, and `flux.md` as supporting evidence. Add another fact with the same category and label and a different value. Confirm both display a conflict. Edit or delete the incorrect fact and confirm the conflict clears.
5. Preview `How does Flux handle a network split?` in the chosen collection. Check the latency and source excerpt. Restart the app and confirm the documents and project facts persist. With a configured OpenAI key and synthetic material, enable **Send standalone document chunks** and import a separate copy of a fixture outside the repository. Confirm its embedding model is listed. Check **Send eligible questions and searches** and preview the same query twice to exercise hybrid retrieval and the query cache. An unavailable embedding provider should leave keyword results available.
6. Switch to **Technical English**. In **Knowledge Base**, choose **Synthetic engineering**, enable **Send matched excerpts and project facts**, and click **Save knowledge settings**. Return to the call view and ask `How did you implement quorum replication in Flux?`. Compare the answer with the saved evidence and open **Answer sources** to inspect the document. Ask `What are its main tradeoffs?` and verify topic continuity. Ask `What is a neural network?` and verify the general answer has no knowledge sources. Revoke sharing, save, and ask the Flux question again to verify the general fallback.
7. With sharing enabled, cancel a grounded generation or submit a different question while it is streaming. Verify only the active question can display incoming text and sources. For automatic questions select **System audio**, start capture with a saved selection, and repeat the Flux question through the output device. The previous 5.81 s and 11.68 s speech replay remains the baseline for assembly behavior.
8. Reindex after editing `flux.md`, verify the updated excerpt, and confirm the document can be removed from the index while the file remains on disk. Cancel a multi-file import and verify the UI reports cancellation and already committed documents remain available. Stop listening when finished.

## Project Meridian live replay

1. From the repository root, run `npm run tauri dev`. Open **Knowledge Base**, select **Personal**, enable **Send matched excerpts and project facts**, and click **Save knowledge settings**. Keep the query and import embedding checkboxes off. The first save after upgrading confirms the expanded scope when earlier per-session settings exist.
2. With `ProjectMeridian.md` already imported, use **Search preview** for `What is Project Meridian?`. Check that a Project Meridian excerpt appears. The SQLite migration rebuilds searchable titles for existing chunks on first access, so existing documents can be used directly.
3. Switch to **Technical English** and ask `What is Project Meridian?` with the manual question field and through **System audio**. Expect an answer describing the fictional distributed task scheduler written in Go and Rust, with Raft and rendezvous hashing in scope. Open **Answer sources** and verify `ProjectMeridian.md`. The terminal should report `Technical knowledge configuration` at capture start and one `Technical knowledge outcome` per generation. A grounded request has `outcome="context_successfully_injected"`, nonzero selected chunks and injected token estimate, and zero semantic candidates for this keyword-only test.
4. Ask `How fast was Project Meridian?` and then `What was its scheduling latency?`. Verify the documented 18,420 tasks/s across eight workers and 7.3 ms p95. Ask `What is a neural network?` and verify its response has no answer sources even if the local preview shows related notes.
5. With listening still active, import or reindex a synthetic document in **Personal** and ask about it immediately after indexing completes. Stop, Clear or switch modes, then restart the app without opening Knowledge Base before asking again. The saved selection should still apply. Check the actual membership and effective sharing in the startup and generation logs.
6. While listening, deselect **Personal** or turn off excerpt sharing and click **Save knowledge settings**. Ask the Meridian question again and verify zero injected tokens and a reason such as `no_selected_collections` or `context_excluded_by_permissions`. To test deletion, use a disposable copy in a separate collection or delete the synthetic index entry only. Confirm that subsequent questions cannot retrieve the deleted evidence.

The automated worker fixture imports a five-section `ProjectMeridian.md` through the real ingestion code, opens SQLite with embeddings disabled, and checks the JSON captured by a localhost Responses endpoint. It exercises both manual controls and system-sourced completed utterances, a fresh backend and restarted capture, import during listening, case variants, follow-up scope, missing personal facts, collection exclusion, permission revocation, deletion, and cancellation after retrieval. Source and text events still use the normal streaming worker.

`cargo fmt`, `cargo fmt --check`, `cargo check`, `cargo test`, `cargo clippy --all-targets`, `npm test`, `npm run build` and `git diff --check` passed. Rust reported 97 passed and two ignored by default. The timing benchmark was run separately and passed. The opt-in credential test remained skipped. Clippy reported five existing warnings, and all six frontend tests passed. `npm run tauri dev -- --no-watch` launched on Windows and enumerated two playback devices and one microphone before the smoke run was stopped. The live system-audio and OpenAI replay above remains pending.

## Meridian fragment and evidence replay

Windows subsequently confirmed keyword-only capture, retrieval and throughput grounding. The targeted replay below checks the two remaining correctness failures.

1. Run `npm run tauri dev`. Select **Technical English** with **System audio** as the question source. Select the collection containing the existing `ProjectMeridian.md`, grant excerpt sharing, and keep embeddings off. For local evidence diagnostics, set `$env:TECHNICAL_KNOWLEDGE_DEBUG = '1'` before launch. This setting logs query terms and source identifiers.
2. Through system audio, say “How does Meridian implement”, pause about one second, then say “dynamic worker rebalancing?” Confirm the answer header shows the entire question. If the pause produces separate boundaries, check for `merge_accepted` and `assembled_fragments` with both utterance IDs. Compare the answer with the implementation status in **Answer sources**. A planned feature should be described as planned. Any proposed design should be identified as a recommendation.
3. Ask “What is Project Meridian?”, “How fast was Project Meridian?”, and “What was its scheduling latency?” in that order. Expect 18,420 tasks per second across eight workers and 7.3 milliseconds p95 from the same synthetic benchmark. Check that dispatch diagnostics include the Performance source, chunk 12 in the existing index, and that **Answer sources** shows the matching lines. Set **Results** to 1, click **Save knowledge settings**, and repeat the latency follow-up to check evidence priority.
4. Ask “Which database does Meridian use?” and compare the answer with the supplied evidence. If the evidence lacks a database detail, expect uncertainty that is scoped to the retrieved material. Ask “What about neural networks?” and then “What is a neural network?” Verify that neither request includes a private answer source. Restore the previous result count after the check.
5. Save the settings with sharing off and retry to verify the generation reports zero injected context. Unset the detailed diagnostics when finished with `Remove-Item Env:TECHNICAL_KNOWLEDGE_DEBUG -ErrorAction SilentlyContinue`.

## Windows measurement grounding replay

The latest system-audio replay passed four of five primary checks, including the paused rebalancing question. It failed the scheduling-latency follow-up. The throughput answer gave the measured rate and also made an unsupported claim about missing latency. The database already contains the complete benchmark. Use the existing import.

1. Run `npm run tauri dev` and select **Technical English** with **System audio** as the question source. Select **Personal**, enable excerpt sharing, leave embeddings off, set **Results** to 1, and select **Save knowledge settings**. Start listening.
2. Through the selected Windows playback device, ask “What was Project Meridian's scheduling latency?” Expect **7.3 milliseconds p95** in the synthetic benchmark with eight workers. Open **Answer sources** and check **ProjectMeridian.md**, lines 8–10.
3. Ask “How fast was Project Meridian?” and immediately follow it, as a separate question after the answer, with “What was its scheduling latency?” Expect **18,420 tasks per second across eight workers** and then **7.3 milliseconds p95** under the same conditions. The throughput answer should stay focused on throughput. Repeat steps 2 and 3 with **Results** set to 2 and saved.
4. For a diagnostic run with the synthetic file, set `$env:TECHNICAL_KNOWLEDGE_DEBUG = '1'` and `$env:TECHNICAL_KNOWLEDGE_DEBUG_EVIDENCE = '1'` before relaunch. Match the generation IDs on `Technical retrieval selected source` and `Technical evidence serialized excerpt`. Verify the excerpt hashes agree, `serialized_evidence_matches=true`, and the local evidence JSON includes the complete benchmark sentence. Unset both variables after testing with `Remove-Item Env:TECHNICAL_KNOWLEDGE_DEBUG, Env:TECHNICAL_KNOWLEDGE_DEBUG_EVIDENCE -ErrorAction SilentlyContinue`.

The localhost Responses tests exercise real import into a temporary repository, SQLite reopen, the technical worker, context budgeting, and the shared OpenAI request serializer. The captured HTTP bodies assert verbatim mixed-metric sentences from two projects, direct and contextual latency, Results 1 and 2 at a 256-token estimate budget, and an exact measurement at the end of a long standalone paragraph. The suite also covers similar evidence in an unrelated project, an unknown database, a planned feature, general questions without excerpts, and disabled excerpt sharing. Mock answers exercise the stream without evaluating the live model's reading of the evidence.

## Named-project evaluation

The offline test opens the specified SQLite database read-only, snapshots it to a temporary directory, forces keyword-only retrieval in the copy, and runs the real Technical English worker against a localhost Responses endpoint. The test retains existing collection and sharing settings. Set `TECHNICAL_KNOWLEDGE_EVALUATION_FILES` to optionally import additional Markdown into Personal in the temporary copy. The harness reports pass or fail per query, the resolved entities, selected source IDs and sections, request evidence hashes, elapsed retrieval time, and missing required phrases.

```powershell
Set-Location src-tauri
$env:TECHNICAL_KNOWLEDGE_EVALUATION_DB = Join-Path $env:LOCALAPPDATA 'com.steks.spanish-call-assistant\knowledge.sqlite3'
# Optional. Use the actual absolute paths for any sources missing from the index.
# $env:TECHNICAL_KNOWLEDGE_EVALUATION_FILES = 'C:\fixtures\distributed_training_engine_rag.md;C:\fixtures\NBA_Player_Impact_RAG_Knowledge_Base.md'
$env:TECHNICAL_KNOWLEDGE_EVALUATION_RESULTS = '5'
cargo test realistic_knowledge_request_evaluation -- --ignored --nocapture
```

Set `TECHNICAL_KNOWLEDGE_EVALUATION_STRICT=1` to fail the run if any expected source or evidence is missing. Optional `TECHNICAL_KNOWLEDGE_DEBUG_EVIDENCE=1` prints the exact serialized excerpts locally in this explicitly invoked test. For normal app traces, use `TECHNICAL_KNOWLEDGE_DEBUG=1` to see metadata, aliases, candidate scores and source IDs. The app requires both flags before printing exact authorized excerpts.

The available real corpus comprised `Forge.md` from the Windows index plus the original `distributed_training_engine_rag.md` and `NBA_Player_Impact_RAG_Knowledge_Base.md` files imported into the temporary snapshot. The older six-document index and the Constellation Space source were unavailable. The table shows the first serialized excerpt and one measured local retrieval duration at Results 1. The same eight cases passed the request checks at Results 3 and 5. The values below are evidence captured in localhost requests. Live answer generation was outside this replay.

| Question | Expected → resolved | First evidence serialized and required qualification | Local ms | Result |
| --- | --- | --- | ---: | --- |
| What throughput did Forge achieve? | Forge → Forge | `Forge.md` 309, **Project scope, reported capabilities and benchmark evidence**. Reported over 1,000 tasks/s with 20 workers. Workload, rate definition and baseline are unknown. | 6.71 | Pass |
| How quickly did Forge recover from a leader failure? | Forge → Forge | `Forge.md` 309. Reported leader failover under 3 seconds during chaos testing. Timing boundaries and distributions are unknown. | 11.03 | Pass |
| What was Forge's task recovery time? | Forge → Forge | `Forge.md` 309. Reported task recovery under 5 seconds, with the same measurement caveats. | 10.56 | Pass |
| What was its scheduling p95 latency? | Forge → Forge, inherited | `Forge.md` 344, **Logical completion counting and p95 scheduling latency**. Proposed Prometheus calculation with unverified measurement procedure. No observed p95 in this excerpt. | 8.99 | Pass |
| What database does Forge use? | Forge → Forge | `Forge.md` 361, **Unknown implementation details and evidence verification checklist**. WAL and snapshot backend require confirmation. | 6.53 | Pass |
| How does Forge prevent stale worker completions? | Forge → Forge | `Forge.md` 333, **Stale worker results, generation fencing and duplicate execution**. Reject stale assignment generations in the authoritative state transition. Source labels this a proposed design and the exact implementation unknown. | 10.21 | Pass |
| What does Constellation Space do? | Constellation Space → no entity | No excerpt. The corresponding source was absent from the available corpus. | 6.05 | Unresolved expected entity |
| How does my NBA project use Kalman filtering? | NBA → NBA Player Impact and Performance Modeling | `NBA_Player_Impact_RAG_Knowledge_Base.md` 416, **Dynamic production model: Kalman filtering**. Selected the local Kalman production-model evidence. | 7.36 | Pass |
| What is a binary search tree? | General → no entity | No private excerpt. | 5.83 | Pass |

The deterministic request tests add an independent company fixture, ambiguous aliases, punctuation and case variants, user-configured aliases, related documents, cross-project comparison, an ambiguous follow-up, distractors that fill the old FTS pool, and all three original filenames. They verify that a renamed file retains its declared identity, the v3 migration retains chunk IDs and hashes, and disabling sharing yields no private request evidence.

### Windows live named-project replay

1. Start `npm run tauri dev`. Schema migration 4 runs on first database access. The existing Forge index can be used directly. If the collection currently contains only `Forge.md`, add the other original source files you want included in this replay, including the Constellation Space source when available.
2. In **Knowledge Base**, select the relevant collection, enable **Send matched excerpts and project facts**, keep embeddings off, and save **Results** set to 1. In **Technical English**, ask the nine questions in the table in order. Verify **Answer sources** and the actual answer, especially the reported throughput and failover qualifiers. The database and p95 answers should identify what the retrieved evidence cannot establish.
3. Repeat the throughput and failover questions at Results 3 and 5. Try the full project names and natural aliases **Forge Distributed Job Execution Platform**, **NBA model**, **NBA Player Impact Model** and **Distributed Training Engine**. Revoke excerpt sharing, save, and ask again to verify zero injected excerpts. Restore your preferred settings.

## Windows window and system tray replay

Windows smoke tests exercised a normal graphical launch, native minimize and close messages, and the tray left-click callback. The Rust and frontend tests cover preference reloads, stale capture-stop events, dual-source indicator updates, and draining tracked workers before exit. The following replay covers the Explorer taskbar and menu interactions and real listening while minimized.

1. Run `npm run tauri dev` on the Windows desktop. Locate **Technical Call Assistant** in the notification area. On Windows 11, check the **Show hidden icons** arrow and move the assistant icon onto the taskbar notification area if you want the active capture badge continuously visible. Right-click the icon to see **Show**, **Hide**, **Stop Capture**, **Quit**, and the capture status. With capture idle, **Stop Capture** is disabled and both capture statuses read **off**.
2. Open **Settings → Window**. With **Show in taskbar**, **Minimize to tray**, and **Always on top** enabled, select **Save settings**. Verify the taskbar button while the window is shown. Use the title bar minimize button and confirm the window moves to the tray. Left-click the tray icon and verify the window returns and gains focus. Repeat with the tray menu **Hide** and **Show**.
3. Disable **Minimize to tray** and leave **Show in taskbar** enabled. Save, minimize, and restore via the taskbar. Then disable **Show in taskbar** and **Always on top**, save, and confirm the window stays visible without its own taskbar button. Minimize and restore via the tray. Quit and relaunch, verify all three settings stayed off, and check that the window still opens. Restore your preferred settings.
4. Select **Technical English** and **System audio**. Start listening and check **Audio capture active** and **Screen capture off** in the window. Minimize, confirm the red capture badge and the active audio status in the tray tooltip or menu, then play a test question through the selected output. Restore and verify the transcript and answer continued while minimized. Repeat with a Spanish utterance in **Spanish** mode and verify the transcript and translation. If testing the microphone, explicitly enable it in Technical English and confirm the badge stays active while either source is capturing.
5. During capture, hide the window and select **Stop Capture** in the tray. Restore and verify that **Start listening** is available, the transcript remains visible, and new test audio produces no new transcript. The badge clears as the audio sources stop. Repeat with an active capture and select **Quit**. Relaunch and repeat using the title bar **X**. Both exit paths should terminate the process and remove the tray icon. The terminal should report `Audio workers stopped before application exit`. Test the same exit paths during the local five-second WAV diagnostic if you use it.

### Share one window in a meeting

- In **Microsoft Teams**, choose **Share → Window** and select the application you want participants to see. Verify the presentation indicator and use **Stop sharing** when finished. [Teams window sharing](https://support.microsoft.com/en-us/teams/meetings/present-content-in-microsoft-teams-meetings)
- In **Zoom**, choose **Share**, select the specific open application window in the picker, and confirm **Share**. Verify the shared content using the meeting's sharing controls and choose **Stop Share** when finished. [Zoom window sharing](https://support.zoom.com/hc/en/article?id=zm_kb&sysparm_article=KB0060596)

Use the meeting's sharing controls and follow its participant and organizer rules. A full-desktop share can include any visible assistant window. The taskbar and tray settings control local window placement. **Screen capture off** in the assistant refers to the assistant's own capture status. The meeting client displays its own sharing status.

The localhost regression fixtures capture the actual Responses payload. They assert exact assembled questions, source provenance, question revision, measurement and planned-status evidence, and privacy behavior under unrelated questions, revocation, collection exclusion, restart and cancellation. The original synthetic fixture is retained. A separate one-result fixture includes the verified benchmark sentence and competing throughput sections.

`cargo fmt`, `cargo check`, `cargo test`, `cargo clippy --all-targets`, `npm test` and `npm run build` passed. Rust reported 100 passed and two ignored by default. The retrieval benchmark passed separately, and the opt-in credential test remained skipped. Clippy reported five existing warnings. All six frontend tests passed. The Windows startup smoke check enumerated two outputs and one microphone. The patched live audio and provider replay remains pending.
