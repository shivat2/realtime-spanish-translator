import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { AudioDeviceSelector } from "./components/AudioDeviceSelector";
import { CredentialSettings } from "./components/CredentialSettings";
import { Header } from "./components/Header";
import { KeyIdeasPanel } from "./components/KeyIdeasPanel";
import { KnowledgeBase } from "./components/KnowledgeBase";
import { ReplyPanel } from "./components/ReplyPanel";
import { SettingsPanel } from "./components/SettingsPanel";
import { StatusBar } from "./components/StatusBar";
import { TechnicalAnswerPanel } from "./components/TechnicalAnswerPanel";
import { TranscriptPanel } from "./components/TranscriptPanel";
import { TranslationPanel } from "./components/TranslationPanel";
import { useKeyboardShortcuts } from "./hooks/useKeyboardShortcuts";
import { useTauriEvents } from "./hooks/useTauriEvents";
import {
  defaultSettings, type AssistantErrorEvent, type AssistantProgress, type AssistantResult,
  type AssistantResultEvent, type AudioConnectionEvent, type AudioDevice, type AudioInputState,
  type AudioLevelEvent, type AudioSource, type CaptureStateEvent, type ConfigurationStatus, type ConnectionStatus,
  type ListeningMode, type QuestionSource, type TechnicalAnswerEvent, type TranscriptEvent, type TranscriptLine, type UserSettings,
} from "./types";

const idleInput: AudioInputState = { status: "idle", level: 0 };
const idleInputs = { system: idleInput, microphone: idleInput };
const startingInput: AudioInputState = { status: "starting", level: 0, connection: "connecting" };

function App() {
  const [devices, setDevices] = useState<AudioDevice[]>([]);
  const [microphones, setMicrophones] = useState<AudioDevice[]>([]);
  const [selectedDevice, setSelectedDevice] = useState("");
  const [selectedMicrophone, setSelectedMicrophone] = useState("");
  const [mode, setMode] = useState<ListeningMode>("spanish");
  const [inputs, setInputs] = useState(idleInputs);
  const [sessionActive, setSessionActive] = useState(false);
  const [busy, setBusy] = useState(false);
  const [diagnosticActive, setDiagnosticActive] = useState(false);
  const [message, setMessage] = useState("");
  const [operationError, setOperationError] = useState(false);
  const [finalized, setFinalized] = useState<TranscriptLine[]>([]);
  const [interim, setInterim] = useState<Partial<Record<AudioSource, string>>>({});
  const [result, setResult] = useState<AssistantResult>();
  const [processing, setProcessing] = useState(false);
  const [pendingSource, setPendingSource] = useState<string>();
  const [streaming, setStreaming] = useState<AssistantProgress>();
  const [technicalReset, setTechnicalReset] = useState(0);
  const [manualSession] = useState(() => crypto.randomUUID());
  const activeCapture = useRef<string | undefined>(undefined);
  const startingCapture = useRef(false);
  const displayGeneration = useRef(0);
  const currentRevision = useRef(0);
  const clearInFlight = useRef(false);
  const [settings, setSettings] = useState(defaultSettings);
  const [showSettings, setShowSettings] = useState(false);
  const [knowledgeOpen, setKnowledgeOpen] = useState(false);
  const [inspectKnowledgeId, setInspectKnowledgeId] = useState<number>();
  const [configuration, setConfiguration] = useState<ConfigurationStatus>();

  const showError = useCallback((error: unknown) => {
    setOperationError(true);
    setMessage(String(error));
  }, []);

  const finishCapture = useCallback(() => {
    activeCapture.current = undefined;
    setSessionActive(false);
    setInputs(idleInputs);
    setInterim({});
  }, []);

  useTauriEvents<{ captureId: string }>("capture-stopped", useCallback(event => {
    if (event.captureId === activeCapture.current) finishCapture();
  }, [finishCapture]));

  const refreshDevices = useCallback(async () => {
    const [outputs, mics] = await Promise.allSettled([
      invoke<AudioDevice[]>("get_audio_devices", { source: "system" }),
      invoke<AudioDevice[]>("get_audio_devices", { source: "microphone" }),
    ]);
    if (outputs.status === "fulfilled") {
      setDevices(outputs.value);
      setSelectedDevice(current => outputs.value.some(device => device.id === current)
        ? current : (outputs.value.find(device => device.isDefault) ?? outputs.value[0])?.id ?? "");
    } else {
      showError(outputs.reason);
    }
    if (mics.status === "fulfilled") {
      setMicrophones(mics.value);
      setSelectedMicrophone(current => mics.value.some(device => device.id === current) ? current : "");
    } else {
      showError(mics.reason);
    }
  }, [showError]);

  useEffect(() => {
    void refreshDevices();
    invoke<UserSettings>("load_settings").then(setSettings).catch(showError);
    invoke<ConfigurationStatus>("get_configuration_status").then(setConfiguration).catch(showError);
  }, [refreshDevices, showError]);

  useTauriEvents<AudioLevelEvent>("audio-level", useCallback(event => {
    if (event.captureId !== activeCapture.current) return;
    setInputs(current => ({ ...current, [event.source]: { ...current[event.source], level: event.level } }));
  }, []));
  useTauriEvents<CaptureStateEvent>("capture-state", useCallback(event => {
    if (event.captureId !== activeCapture.current) return;
    setInputs(current => ({
      ...current,
      [event.source]: {
        ...current[event.source],
        status: event.state,
        level: 0,
        format: event.state === "capturing" ? event.format : undefined,
        captureError: event.state === "error" ? event.message : undefined,
      },
    }));
  }, []));
  useTauriEvents<AudioConnectionEvent>("audio-connection", useCallback(event => {
    if (event.captureId !== activeCapture.current) return;
    setInputs(current => ({
      ...current,
      [event.source]: { ...current[event.source], connection: event.status, connectionMessage: event.message },
    }));
    if (event.status === "error" || event.status === "reconnecting") {
      setInterim(current => ({ ...current, [event.source]: undefined }));
    }
  }, []));

  const acceptCaptureGeneration = useCallback((event: { captureId: string; displayGeneration: number }) => {
    if (clearInFlight.current || event.captureId !== activeCapture.current) return false;
    if (startingCapture.current && event.displayGeneration > displayGeneration.current) {
      displayGeneration.current = event.displayGeneration;
    }
    return event.displayGeneration === displayGeneration.current;
  }, []);
  useTauriEvents<TranscriptEvent>("transcript-interim", useCallback(event => {
    if (acceptCaptureGeneration(event)) setInterim(current => ({ ...current, [event.source]: event.text }));
  }, [acceptCaptureGeneration]));
  useTauriEvents<TranscriptEvent>("transcript-final", useCallback(event => {
    if (!acceptCaptureGeneration(event)) return;
    setInterim(current => ({ ...current, [event.source]: undefined }));
    setFinalized(current => [...current, { text: event.text, source: event.source }]);
  }, [acceptCaptureGeneration]));
  const acceptTechnical = useCallback((event: TechnicalAnswerEvent) => {
    if (event.sessionId === manualSession) {
      return !clearInFlight.current && !activeCapture.current && event.displayGeneration === displayGeneration.current;
    }
    return acceptCaptureGeneration({ captureId: event.sessionId, displayGeneration: event.displayGeneration });
  }, [acceptCaptureGeneration, manualSession]);
  const readDisplayGeneration = useCallback(() => displayGeneration.current, []);
  const openKnowledgeSource = useCallback((documentId: number) => {
    setInspectKnowledgeId(documentId);
    setKnowledgeOpen(true);
  }, []);
  const setQuestionSource = useCallback((questionSource: QuestionSource) =>
    setSettings(current => ({ ...current, technical: { ...current.technical, questionSource } })), []);

  useTauriEvents<{ text: string; revision: number; displayGeneration: number; updating?: boolean }>("utterance-complete", useCallback(event => {
    if (clearInFlight.current || event.displayGeneration !== displayGeneration.current || event.revision < currentRevision.current) return;
    currentRevision.current = event.revision;
    setPendingSource(event.text);
    setStreaming({
      revision: event.revision, displayGeneration: event.displayGeneration, sourceSpanish: event.text,
      phase: event.updating ? "updating" : "translating", translation: "", keyIdeas: [],
      suggestedReplySpanish: "", suggestedReplyEnglish: "",
    });
    setProcessing(true);
    setOperationError(false);
    setMessage(event.updating ? "Updating with continued speech…" : "");
  }, []));
  useTauriEvents<AssistantProgress>("assistant-progress", useCallback(event => {
    if (clearInFlight.current || event.displayGeneration !== displayGeneration.current || event.revision < currentRevision.current) return;
    currentRevision.current = event.revision;
    setPendingSource(event.sourceSpanish);
    setStreaming(event);
    setProcessing(true);
  }, []));
  useTauriEvents<AssistantResultEvent>("assistant-result", useCallback(event => {
    if (clearInFlight.current || event.displayGeneration !== displayGeneration.current || event.revision < currentRevision.current) return;
    currentRevision.current = event.revision;
    setResult(event.result);
    setStreaming(undefined);
    setPendingSource(undefined);
    setProcessing(false);
    setMessage("");
  }, []));
  useTauriEvents<AssistantErrorEvent>("assistant-error", useCallback(event => {
    if (clearInFlight.current || event.displayGeneration !== displayGeneration.current || (event.revision !== undefined && event.revision < currentRevision.current)) return;
    setPendingSource(undefined);
    setStreaming(undefined);
    setProcessing(false);
    showError(event.message);
  }, [showError]));

  const start = async () => {
    if (activeCapture.current || clearInFlight.current || busy || diagnosticActive || !selectedDevice) return;
    const captureId = crypto.randomUUID();
    const microphoneDeviceId = mode === "technical" ? selectedMicrophone || null : null;
    activeCapture.current = captureId;
    startingCapture.current = true;
    currentRevision.current = 0;
    setSessionActive(true);
    setBusy(true);
    setOperationError(false);
    setMessage("");
    setInterim({});
    setPendingSource(undefined);
    setStreaming(undefined);
    setProcessing(false);
    setTechnicalReset(version => version + 1);
    setInputs({ system: startingInput, microphone: microphoneDeviceId ? startingInput : idleInput });

    try {
      const started = await invoke<{ displayGeneration: number }>("start_listening", {
        request: { captureId, mode, deviceId: selectedDevice, microphoneDeviceId, settings },
      });
      displayGeneration.current = started.displayGeneration;
    } catch (error) {
      activeCapture.current = undefined;
      setSessionActive(false);
      setInputs(idleInputs);
      showError(error);
    } finally {
      startingCapture.current = false;
      setBusy(false);
    }
  };
  const stop = async () => {
    setBusy(true);
    try {
      await invoke("stop_listening");
      finishCapture();
    } catch (error) {
      showError(error);
    } finally {
      setBusy(false);
    }
  };
  const runAction = async (action: "regenerate" | "shorter" | "formal" | "simpler" | "detailed") => {
    if (mode !== "spanish" || !result || processing || busy || !configuration?.openaiAvailable) return;
    setOperationError(false);
    setProcessing(true);
    try {
      await invoke("regenerate_reply", { request: { sourceSpanish: result.sourceSpanish, action, settings } });
    } catch (error) {
      setStreaming(undefined);
      setPendingSource(undefined);
      setProcessing(false);
      showError(error);
    }
  };
  const save = async () => {
    try {
      await invoke("save_settings", { settings });
      setShowSettings(false);
    } catch (error) {
      showError(error);
    }
  };
  const copy = async () => {
    if (mode !== "spanish" || !result) return;
    try {
      await writeText(result.suggestedReplySpanish);
      setMessage("Spanish response copied.");
    } catch (error) {
      showError(error);
    }
  };
  const said = async () => {
    if (!result) return;
    try {
      await invoke("add_user_turn", { spanish: result.suggestedReplySpanish, english: result.suggestedReplyEnglish });
      setMessage("Added as a confirmed user turn.");
    } catch (error) {
      showError(error);
    }
  };
  const resetPersonalContext = async () => {
    if (!window.confirm("Reset all saved personal context? This cannot be undone.")) return;
    try {
      setSettings(await invoke<UserSettings>("reset_personal_context"));
      setMessage("Personal context reset.");
    } catch (error) {
      showError(error);
    }
  };
  const debugCapture = async () => {
    setDiagnosticActive(true);
    setOperationError(false);
    setMessage("Recording 5-second loopback diagnostic…");
    try {
      await invoke("debug_capture_wav", { deviceId: selectedDevice });
      setMessage("WAV diagnostic saved in your app data directory.");
    } catch (error) {
      showError(error);
    } finally {
      setDiagnosticActive(false);
    }
  };
  const clear = async (nextMode?: ListeningMode) => {
    if (clearInFlight.current || busy) return;
    clearInFlight.current = true;
    setBusy(true);
    try {
      const cleared = await invoke<{ displayGeneration: number }>("clear_conversation");
      displayGeneration.current = cleared.displayGeneration;
      currentRevision.current = 0;
      setFinalized([]);
      setInterim({});
      setPendingSource(undefined);
      setStreaming(undefined);
      setResult(undefined);
      setTechnicalReset(version => version + 1);
      setProcessing(false);
      setOperationError(false);
      setMessage("");
      if (nextMode) setMode(nextMode);
    } catch (error) {
      showError(error);
    } finally {
      clearInFlight.current = false;
      setBusy(false);
    }
  };

  useKeyboardShortcuts({
    generate: () => runAction("regenerate"), copy,
    regenerate: () => runAction("regenerate"), dismiss: () => setShowSettings(false),
  });

  const activeInputs = Object.values(inputs).filter(input => input.status === "starting" || input.status === "capturing");
  const audioCapture = diagnosticActive || activeInputs.some(input => input.status === "capturing") ? "active"
    : activeInputs.length ? "starting" : "off";
  const status: ConnectionStatus = processing ? "processing"
    : activeInputs.some(input => input.connection === "speech_detected") ? "speech_detected"
    : activeInputs.some(input => input.connection === "listening") ? "listening"
    : activeInputs.some(input => input.connection === "reconnecting") ? "reconnecting"
    : operationError || (sessionActive && !activeInputs.length) ? "error"
    : sessionActive ? "connecting" : "idle";

  return <main>
    <Header status={status} audioCapture={audioCapture} onSettings={() => setShowSettings(true)} knowledgeOpen={knowledgeOpen}
      onKnowledge={() => { setInspectKnowledgeId(undefined); setKnowledgeOpen(open => !open); }} />
    {configuration && !configuration.deepgramAvailable && <div className="warning">Deepgram API key is missing. You can still run the WAV test.</div>}
    {configuration && !configuration.openaiAvailable && <div className="warning">OpenAI API key is missing. Response generation is disabled.</div>}
    <AudioDeviceSelector
      mode={mode} onModeChange={value => void clear(value)}
      system={{ devices, selected: selectedDevice, input: inputs.system, onSelect: setSelectedDevice }}
      microphone={{ devices: microphones, selected: selectedMicrophone, input: inputs.microphone, onSelect: setSelectedMicrophone }}
      sessionActive={sessionActive} busy={busy} diagnosticActive={diagnosticActive}
      canStart={!!configuration?.deepgramAvailable && !!selectedDevice}
      onRefresh={refreshDevices} onStart={start} onStop={stop} onDebugCapture={debugCapture}
    />
    <KnowledgeBase active={knowledgeOpen} inspectId={inspectKnowledgeId} />
    <div hidden={knowledgeOpen}>
    {mode === "technical" && configuration?.openaiAvailable && <TechnicalAnswerPanel
      sessionId={activeCapture.current ?? manualSession} resetVersion={technicalReset}
      readDisplayGeneration={readDisplayGeneration} accept={acceptTechnical}
      listening={sessionActive} busy={busy} questionSource={settings.technical.questionSource}
      onQuestionSource={setQuestionSource} onInspectSource={openKnowledgeSource}
    />}
    <TranscriptPanel mode={mode} finalized={finalized} interim={interim} onClear={() => void clear()} disabled={busy} />
    {mode === "spanish" && <>
      <TranslationPanel source={pendingSource ?? streaming?.sourceSpanish ?? result?.sourceSpanish} translation={streaming?.translation ?? result?.englishTranslation} loading={processing} phase={streaming?.phase} />
      <KeyIdeasPanel ideas={streaming?.keyIdeas ?? result?.keyIdeas} loading={processing} />
      <ReplyPanel result={result} streaming={streaming} loading={processing}
        onCopy={copy} onRegenerate={() => runAction("regenerate")} onShorter={() => runAction("shorter")}
        onFormal={() => runAction("formal")} onSimpler={() => runAction("simpler")} onDetailed={() => runAction("detailed")} onSaid={said} />
    </>}
    </div>
    {showSettings && <SettingsPanel settings={settings} onChange={setSettings} onSave={save} onClose={() => setShowSettings(false)} onResetPersonalContext={resetPersonalContext}>
      <CredentialSettings configuration={configuration} onChange={setConfiguration} />
    </SettingsPanel>}
    <StatusBar status={operationError ? "error" : status} message={message} />
  </main>;
}

export default App;
