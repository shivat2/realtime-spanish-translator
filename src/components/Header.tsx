import type { ConnectionStatus } from "../types";

const labels: Record<ConnectionStatus, string> = {
  idle: "Idle", connecting: "Connecting", listening: "Listening", speech_detected: "Speech detected",
  processing: "Processing", reconnecting: "Reconnecting", error: "Error"
};

export function Header({ status, onSettings, knowledgeOpen, onKnowledge }: {
  status: ConnectionStatus; onSettings: () => void; knowledgeOpen: boolean; onKnowledge: () => void;
}) {
  return <header className="header">
    <div><h1>Technical Call Assistant</h1><span className={`status-dot ${status}`} /> {labels[status]}</div>
    <div className="header-actions"><button onClick={onKnowledge} aria-expanded={knowledgeOpen}>
      {knowledgeOpen ? "Back to call" : "Knowledge Base"}
    </button><button className="icon-button" onClick={onSettings} aria-label="Open settings">⚙</button></div>
  </header>;
}
