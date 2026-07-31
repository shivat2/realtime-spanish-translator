import type { ConnectionStatus } from "../types";

const labels: Record<ConnectionStatus, string> = {
  idle: "Idle", connecting: "Connecting", listening: "Listening", speech_detected: "Speech detected",
  processing: "Processing", reconnecting: "Reconnecting", error: "Error"
};

export function Header({ status, onSettings }: { status: ConnectionStatus; onSettings: () => void }) {
  return <header className="header"><div><h1>Spanish Call Assistant</h1><span className={`status-dot ${status}`} /> {labels[status]}</div><button className="icon-button" onClick={onSettings} aria-label="Open settings">⚙</button></header>;
}
