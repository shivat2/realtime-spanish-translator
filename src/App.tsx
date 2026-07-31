import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { AudioDeviceSelector } from "./components/AudioDeviceSelector";
import { Header } from "./components/Header";
import { KeyIdeasPanel } from "./components/KeyIdeasPanel";
import { ReplyPanel } from "./components/ReplyPanel";
import { SettingsPanel } from "./components/SettingsPanel";
import { StatusBar } from "./components/StatusBar";
import { TranscriptPanel } from "./components/TranscriptPanel";
import { TranslationPanel } from "./components/TranslationPanel";
import { useKeyboardShortcuts } from "./hooks/useKeyboardShortcuts";
import { useTauriEvents } from "./hooks/useTauriEvents";
import { defaultSettings, type AssistantErrorEvent, type AssistantProgress, type AssistantResult, type AssistantResultEvent, type AudioDevice, type ConnectionStatus, type StatusEvent, type TranscriptEvent, type UserSettings } from "./types";

function App() {
  const [devices, setDevices] = useState<AudioDevice[]>([]); const [selectedDevice, setSelectedDevice] = useState("");
  const [status, setStatus] = useState<ConnectionStatus>("idle"); const [message, setMessage] = useState("");
  const [audioLevel, setAudioLevel] = useState(0); const [format, setFormat] = useState<string>();
  const [finalized, setFinalized] = useState<string[]>([]); const [interim, setInterim] = useState("");
  const recentFinals = useRef(new Map<string, number>());
  const [result, setResult] = useState<AssistantResult>(); const [processing, setProcessing] = useState(false);
  const [pendingSource, setPendingSource] = useState<string>();
  const [streaming, setStreaming] = useState<AssistantProgress>();
  const displayGeneration = useRef(0); const currentRevision = useRef(0); const clearSequence = useRef(0); const clearInFlight = useRef(false);
  const [settings, setSettings] = useState<UserSettings>(defaultSettings); const [showSettings, setShowSettings] = useState(false);
  const [configuration, setConfiguration] = useState({ deepgramAvailable: false, openaiAvailable: false });

  const refreshDevices = useCallback(async () => { try { const next = await invoke<AudioDevice[]>("get_audio_devices"); setDevices(next); setSelectedDevice(current => current || next.find(d => d.isDefault)?.id || next[0]?.id || ""); } catch (error) { setStatus("error"); setMessage(String(error)); } }, []);
  useEffect(() => { refreshDevices(); invoke<UserSettings>("load_settings").then(setSettings).catch(() => undefined); invoke<typeof configuration>("get_configuration_status").then(setConfiguration).catch(() => undefined); }, [refreshDevices]);
  useTauriEvents<StatusEvent>("status-changed", useCallback(payload => { if (clearInFlight.current || payload.displayGeneration !== displayGeneration.current) return; setStatus(payload.status); setMessage(payload.message || ""); }, []));
  useTauriEvents<number>("audio-level", useCallback(setAudioLevel, []));
  useTauriEvents<TranscriptEvent>("transcript-interim", useCallback(payload => { if (!clearInFlight.current && payload.displayGeneration === displayGeneration.current) setInterim(payload.text); }, []));
  useTauriEvents<TranscriptEvent>("transcript-final", useCallback(payload => {
    if (clearInFlight.current || payload.displayGeneration !== displayGeneration.current) return;
    const now = Date.now();
    const previous = recentFinals.current.get(payload.text);
    for (const [text, receivedAt] of recentFinals.current) if (now - receivedAt > 2_000) recentFinals.current.delete(text);
    if (previous && now - previous < 2_000) return;
    recentFinals.current.set(payload.text, now);
    setInterim("");
    setFinalized(current => [...current, payload.text]);
  }, []));
  useTauriEvents<{ text: string; revision: number; displayGeneration: number; updating?: boolean }>("utterance-complete", useCallback(payload => {
    if (clearInFlight.current || payload.displayGeneration !== displayGeneration.current) return;
    currentRevision.current = payload.revision;
    setPendingSource(payload.text); setStreaming({ revision: payload.revision, displayGeneration: payload.displayGeneration, sourceSpanish: payload.text, phase: payload.updating ? "updating" : "translating", translation: "", keyIdeas: [], suggestedReplySpanish: "", suggestedReplyEnglish: "" }); setProcessing(true);
    if (payload.updating) setMessage("Updating with continued speech...");
  }, []));
  useTauriEvents<AssistantProgress>("assistant-progress", useCallback(payload => {
    if (clearInFlight.current || payload.displayGeneration !== displayGeneration.current || payload.revision < currentRevision.current) return;
    currentRevision.current = payload.revision;
    setPendingSource(payload.sourceSpanish); setStreaming(payload); setProcessing(true);
  }, []));
  useTauriEvents<AssistantResultEvent>("assistant-result", useCallback(payload => {
    if (clearInFlight.current || payload.displayGeneration !== displayGeneration.current || payload.revision < currentRevision.current) return;
    currentRevision.current = payload.revision;
    setResult(payload.result); setStreaming(undefined); setPendingSource(undefined); setProcessing(false);
  }, []));
  useTauriEvents<AssistantErrorEvent>("assistant-error", useCallback(payload => { if (clearInFlight.current || payload.displayGeneration !== displayGeneration.current || (payload.revision !== undefined && payload.revision < currentRevision.current)) return; setMessage(payload.message); setPendingSource(undefined); setStreaming(undefined); setStatus("error"); setProcessing(false); }, []));
  useTauriEvents<AssistantErrorEvent>("capture-error", useCallback(payload => { if (payload.displayGeneration !== displayGeneration.current) return; setMessage(payload.message); setStatus("error"); }, []));
  useTauriEvents<{ format: string }>("capture-format", useCallback(payload => setFormat(payload.format), []));

  const start = async () => { try { const started = await invoke<{ displayGeneration: number }>("start_listening", { request: { deviceId: selectedDevice, settings } }); displayGeneration.current = started.displayGeneration; currentRevision.current = 0; clearInFlight.current = false; setStatus("connecting"); } catch (error) { setStatus("error"); setMessage(String(error)); } };
  const stop = async () => { await invoke("stop_listening"); setStatus("idle"); setAudioLevel(0); };
  const runAction = async (action: "regenerate" | "shorter" | "formal" | "simpler" | "detailed") => { if (!result || processing || !configuration.openaiAvailable) return; setProcessing(true); try { await invoke("regenerate_reply", { request: { sourceSpanish: result.sourceSpanish, action, settings } }); } catch (error) { setProcessing(false); setStatus("error"); setMessage(String(error)); } };
  const save = async () => { await invoke("save_settings", { settings }); setShowSettings(false); };
  const copy = async () => { if (result) { await writeText(result.suggestedReplySpanish); setMessage("Spanish response copied."); } };
  const said = async () => { if (result) { await invoke("add_user_turn", { spanish: result.suggestedReplySpanish, english: result.suggestedReplyEnglish }); setMessage("Added as a confirmed user turn."); } };
  const resetPersonalContext = async () => { if (!window.confirm("Reset all saved personal context? This cannot be undone.")) return; try { const reset = await invoke<UserSettings>("reset_personal_context"); setSettings(reset); setMessage("Personal context reset."); } catch (error) { setStatus("error"); setMessage(String(error)); } };
  const debugCapture = async () => { try { setMessage("Recording 5-second loopback diagnostic…"); await invoke("debug_capture_wav", { deviceId: selectedDevice }); setMessage("WAV diagnostic saved in your app data directory."); } catch (error) { setStatus("error"); setMessage(String(error)); } };
  const clear = async () => { const sequence = ++clearSequence.current; clearInFlight.current = true; recentFinals.current.clear(); currentRevision.current = 0; setFinalized([]); setInterim(""); setPendingSource(undefined); setStreaming(undefined); setResult(undefined); setProcessing(false); setMessage(""); try { const cleared = await invoke<{ displayGeneration: number; status: ConnectionStatus }>("clear_conversation"); if (sequence !== clearSequence.current) return; displayGeneration.current = cleared.displayGeneration; setStatus(cleared.status); clearInFlight.current = false; } catch (error) { if (sequence === clearSequence.current) { clearInFlight.current = false; setStatus("error"); setMessage(String(error)); } } };
  useKeyboardShortcuts({ generate: () => runAction("regenerate"), copy, regenerate: () => runAction("regenerate"), dismiss: () => setShowSettings(false) });

  return <main><Header status={status} onSettings={() => setShowSettings(true)} />{!configuration.deepgramAvailable && <div className="warning">Deepgram API key is missing. You can still run the 5-second WAV capture test.</div>} {!configuration.openaiAvailable && <div className="warning">OpenAI API key is missing. Response generation is disabled.</div>}<AudioDeviceSelector devices={devices} selected={selectedDevice} isListening={status === "listening" || status === "connecting" || status === "speech_detected"} audioLevel={audioLevel} format={format} disabled={!configuration.deepgramAvailable} onSelect={setSelectedDevice} onRefresh={refreshDevices} onStart={start} onStop={stop} onDebugCapture={debugCapture} /><TranscriptPanel finalized={finalized} interim={interim} onClear={clear} /><TranslationPanel source={pendingSource ?? streaming?.sourceSpanish ?? result?.sourceSpanish} translation={streaming?.translation ?? result?.englishTranslation} loading={processing} phase={streaming?.phase} /><KeyIdeasPanel ideas={streaming?.keyIdeas ?? result?.keyIdeas} loading={processing} /><ReplyPanel result={result} streaming={streaming} loading={processing} onCopy={copy} onRegenerate={() => runAction("regenerate")} onShorter={() => runAction("shorter")} onFormal={() => runAction("formal")} onSimpler={() => runAction("simpler")} onDetailed={() => runAction("detailed")} onSaid={said} />{showSettings && <SettingsPanel settings={settings} onChange={setSettings} onSave={save} onClose={() => setShowSettings(false)} onResetPersonalContext={resetPersonalContext} />}<StatusBar status={status} message={message} /></main>;
}
export default App;
