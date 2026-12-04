import type { AudioDevice, AudioInputState, AudioSource, ListeningMode } from "../types";

type DeviceSelection = {
  devices: AudioDevice[];
  selected: string;
  input: AudioInputState;
  onSelect: (id: string) => void;
};

type Props = {
  mode: ListeningMode;
  onModeChange: (mode: ListeningMode) => void;
  system: DeviceSelection;
  microphone: DeviceSelection;
  sessionActive: boolean;
  busy: boolean;
  diagnosticActive: boolean;
  canStart: boolean;
  onRefresh: () => void;
  onStart: () => void;
  onStop: () => void;
  onDebugCapture: () => void;
};

function InputSelector({ source, selection, disabled }: {
  source: AudioSource;
  selection: DeviceSelection;
  disabled: boolean;
}) {
  const microphone = source === "microphone";
  const label = microphone ? "Microphone" : "System audio";
  const { input } = selection;
  const levelPercent = Math.round(Math.min(1, Math.max(0, input.level)) * 100);

  return <div className="audio-source">
    <label className="device-row">
      {label}
      <select value={selection.selected} onChange={event => selection.onSelect(event.target.value)} disabled={disabled}>
        {microphone && <option value="">Off</option>}
        {!microphone && !selection.devices.length && <option value="">No output devices found</option>}
        {selection.devices.map(device => <option key={device.id} value={device.id}>
          {device.name}{device.isDefault ? " (Default)" : ""}
        </option>)}
      </select>
    </label>
    <div className="meter-row">
      <div className="meter" role="meter" aria-label={label + " level"} aria-valuemin={0} aria-valuemax={100} aria-valuenow={levelPercent}>
        <i style={{ width: levelPercent + "%" }} />
      </div>
      <small>{input.status === "capturing" ? "Capturing" : input.status === "starting" ? "Starting capture" : "Capture off"}</small>
    </div>
    {input.format && <small>{input.format}</small>}
    {input.captureError && <p className="warning" role="alert">{input.captureError}</p>}
    {input.connectionMessage && <p className="warning" role="status">{input.connectionMessage}</p>}
  </div>;
}

export function AudioDeviceSelector(props: Props) {
  const { mode, sessionActive, busy, diagnosticActive } = props;
  const locked = sessionActive || busy || diagnosticActive;
  return <section className="card audio-controls">
    <label className="device-row">Session mode
      <select value={mode} disabled={locked} onChange={event => props.onModeChange(event.target.value as ListeningMode)}>
        <option value="spanish">Spanish assistant</option>
        <option value="technical">Technical English</option>
      </select>
    </label>
    <InputSelector source="system" selection={props.system} disabled={locked} />
    {mode === "technical" && <InputSelector source="microphone" selection={props.microphone} disabled={locked} />}
    <p className="capture-disclosure">
      Deepgram transcribes all audio from the selected output.
      {mode === "technical" && " An enabled microphone is sent as a separate stream."}
      {mode === "spanish"
        ? " OpenAI receives transcript text to generate translations and replies."
        : " OpenAI receives questions and recent transcript text to generate answers when configured."}
    </p>
    <div className="button-row">
      {sessionActive
        ? <button className="danger" onClick={props.onStop} disabled={busy}>Stop listening</button>
        : <button className="primary" onClick={props.onStart} disabled={locked || !props.canStart}>Start listening</button>}
      <button onClick={props.onRefresh} disabled={locked}>Refresh devices</button>
      <button onClick={props.onDebugCapture} disabled={locked || !props.system.selected}>
        {diagnosticActive ? "Recording WAV…" : "5-second WAV test"}
      </button>
    </div>
  </section>;
}
