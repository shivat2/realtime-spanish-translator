import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { AudioDeviceSelector } from "./components/AudioDeviceSelector";
import { Header } from "./components/Header";
import { ReplyPanel } from "./components/ReplyPanel";
import { SettingsPanel } from "./components/SettingsPanel";
import { StatusBar } from "./components/StatusBar";
import { TranscriptPanel } from "./components/TranscriptPanel";
import { TranslationPanel } from "./components/TranslationPanel";
import { useKeyboardShortcuts } from "./hooks/useKeyboardShortcuts";
import { useTauriEvents } from "./hooks/useTauriEvents";
import { defaultSettings, type AssistantResult, type AudioDevice, type ConnectionStatus, type UserSettings } from "./types";

function App() {
  const [devices, setDevices] = useState<AudioDevice[]>([]); const [selectedDevice, setSelectedDevice] = useState("");
  const [status, setStatus] = useState<ConnectionStatus>("idle"); const [message, setMessage] = useState("");
  const [audioLevel, setAudioLevel] = useState(0); const [format, setFormat] = useState<string>();
  const [finalized, setFinalized] = useState<string[]>([]); const [interim, setInterim] = useState("");
  const [result, setResult] = useState<AssistantResult>(); const [processing, setProcessing] = useState(false);
  const [settings, setSettings] = useState<UserSettings>(defaultSettings); const [showSettings, setShowSettings] = useState(false);
  const [configuration, setConfiguration] = useState({ deepgramAvailable: false, openaiAvailable: false });

  const refreshDevices = useCallback(async () => { try { const next = await invoke<AudioDevice[]>("get_audio_devices"); setDevices(next); setSelectedDevice(current => current || next.find(d => d.isDefault)?.id || next[0]?.id || ""); } catch (error) { setStatus("error"); setMessage(String(error)); } }, []);
  useEffect(() => { refreshDevices(); invoke<UserSettings>("load_settings").then(setSettings).catch(() => undefined); invoke<typeof configuration>("get_configuration_status").then(setConfiguration).catch(() => undefined); }, [refreshDevices]);
  useTauriEvents<{ status: ConnectionStatus; message?: string }>("status-changed", useCallback(payload => { setStatus(payload.status); setMessage(payload.message || ""); }, []));
  useTauriEvents<number>("audio-level", useCallback(setAudioLevel, []));
  useTauriEvents<{ text: string }>("transcript-interim", useCallback(payload => setInterim(payload.text), []));
  useTauriEvents<{ text: string }>("transcript-final", useCallback(payload => { setInterim(""); setFinalized(current => [...current, payload.text]); }, []));
  useTauriEvents<AssistantResult>("assistant-result", useCallback(payload => { setResult(payload); setProcessing(false); }, []));
  useTauriEvents<{ message: string }>("assistant-error", useCallback(payload => { setMessage(payload.message); setStatus("error"); setProcessing(false); }, []));
  useTauriEvents<{ message: string }>("capture-error", useCallback(payload => { setMessage(payload.message); setStatus("error"); }, []));
  useTauriEvents<{ format: string }>("capture-format", useCallback(payload => setFormat(payload.format), []));

  const start = async () => { try { await invoke("start_listening", { request: { deviceId: selectedDevice, settings } }); } catch (error) { setStatus("error"); setMessage(String(error)); } };
  const stop = async () => { await invoke("stop_listening"); setStatus("idle"); setAudioLevel(0); };
  const runAction = async (action: "regenerate" | "shorter" | "formal") => { if (!result || processing || !configuration.openaiAvailable) return; setProcessing(true); try { await invoke("regenerate_reply", { request: { sourceSpanish: result.sourceSpanish, action, settings } }); } catch (error) { setProcessing(false); setStatus("error"); setMessage(String(error)); } };
  const save = async () => { await invoke("save_settings", { settings }); setShowSettings(false); };
  const copy = async () => { if (result) { await writeText(result.suggestedReplySpanish); setMessage("Spanish response copied."); } };
  const said = async () => { if (result) { await invoke("add_user_turn", { spanish: result.suggestedReplySpanish, english: result.suggestedReplyEnglish }); setMessage("Added as a confirmed user turn."); } };
  const debugCapture = async () => { try { setMessage("Recording 5-second loopback diagnostic…"); await invoke("debug_capture_wav", { deviceId: selectedDevice }); setMessage("WAV diagnostic saved in your app data directory."); } catch (error) { setStatus("error"); setMessage(String(error)); } };
  const clear = async () => { setFinalized([]); setInterim(""); setResult(undefined); await invoke("clear_conversation"); };
  useKeyboardShortcuts({ generate: () => runAction("regenerate"), copy, regenerate: () => runAction("regenerate"), dismiss: () => setShowSettings(false) });

  return <main><Header status={status} onSettings={() => setShowSettings(true)} />{!configuration.deepgramAvailable && <div className="warning">Deepgram API key is missing. You can still run the 5-second WAV capture test.</div>} {!configuration.openaiAvailable && <div className="warning">OpenAI API key is missing. Response generation is disabled.</div>}<AudioDeviceSelector devices={devices} selected={selectedDevice} isListening={status === "listening" || status === "connecting" || status === "speech_detected"} audioLevel={audioLevel} format={format} disabled={!configuration.deepgramAvailable} onSelect={setSelectedDevice} onRefresh={refreshDevices} onStart={start} onStop={stop} onDebugCapture={debugCapture} /><TranscriptPanel finalized={finalized} interim={interim} onClear={clear} /><TranslationPanel source={result?.sourceSpanish} translation={result?.englishTranslation} loading={processing} /><ReplyPanel result={result} loading={processing} onCopy={copy} onRegenerate={() => runAction("regenerate")} onShorter={() => runAction("shorter")} onFormal={() => runAction("formal")} onSaid={said} />{showSettings && <SettingsPanel settings={settings} onChange={setSettings} onSave={save} onClose={() => setShowSettings(false)} />}<StatusBar status={status} message={message} /></main>;
}
export default App;
