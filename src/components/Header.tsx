import type { ConnectionStatus } from "../types";

const labels: Record<ConnectionStatus, string> = {
  idle: "Idle", connecting: "Connecting", listening: "Listening", speech_detected: "Speech detected",
  processing: "Processing", reconnecting: "Reconnecting", error: "Error"
};

export function Header({ status, audioCapture, onSettings, knowledgeOpen, onKnowledge }: {
  status: ConnectionStatus; audioCapture: "off" | "starting" | "active";
  onSettings: () => void; knowledgeOpen: boolean; onKnowledge: () => void;
}) {
  return <header className="header">
    <div>
      <h1>Technical Call Assistant</h1>
      <span className={`status-dot ${status}`} aria-hidden="true" /> {labels[status]}
      <div className="capture-status" role="status">
        <span className={audioCapture === "active" ? "capture-active" : undefined}>Audio capture {audioCapture}</span>
        <span>Screen capture off</span>
      </div>
    </div>
    <div className="header-actions"><button onClick={onKnowledge} aria-expanded={knowledgeOpen}>
      {knowledgeOpen ? "Back to call" : "Knowledge Base"}
    </button><button className="icon-button" onClick={onSettings} aria-label="Open settings">⚙</button></div>
  </header>;
}
