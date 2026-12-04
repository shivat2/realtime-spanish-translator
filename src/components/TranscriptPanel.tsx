import { useEffect, useRef } from "react";
import type { AudioSource, ListeningMode, TranscriptLine } from "../types";

const labels: Record<AudioSource, string> = { system: "System", microphone: "Microphone" };
const sources = ["system", "microphone"] as const;

export function TranscriptPanel({ mode, finalized, interim, onClear, disabled }: {
  mode: ListeningMode;
  finalized: TranscriptLine[];
  interim: Partial<Record<AudioSource, string>>;
  onClear: () => void;
  disabled: boolean;
}) {
  const language = mode === "spanish" ? "Spanish" : "English";
  const speaker = (source: AudioSource) => mode === "technical" && <strong>{labels[source]} </strong>;
  const transcript = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const panel = transcript.current;
    if (panel) panel.scrollTop = panel.scrollHeight;
  }, [finalized, interim]);
  return <section className="card panel">
    <div className="panel-heading"><div className="section-title">{language} transcript</div><button onClick={onClear} disabled={disabled}>Clear</button></div>
    <div ref={transcript} className="transcript" aria-live="polite">
      {finalized.length === 0 && sources.every(source => !interim[source]) && <span className="placeholder">Live {language} transcript will appear here.</span>}
      {finalized.map(({ source, text }, index) => <p key={index}>{speaker(source)}{text}</p>)}
      {sources.map(source => interim[source] && <p key={source} className="interim">{speaker(source)}{interim[source]}</p>)}
    </div>
  </section>;
}
