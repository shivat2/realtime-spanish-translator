export function TranslationPanel({ source, translation, loading, phase }: { source?: string; translation?: string; loading: boolean; phase?: "updating" | "translating" | "key_ideas" | "generating_reply" }) {
  const status = phase === "updating" ? "Updating with continued speech..." : phase === "generating_reply" ? "Generating reply..." : "Translating...";
  return <section className="card panel"><div className="section-title">English translation</div>{source ? <><p className="source">{source}</p>{translation ? <p>{translation}</p> : loading ? <p className="placeholder">{status}</p> : <p>Translation unavailable.</p>}</> : <p className="placeholder">The latest completed utterance will be translated here.</p>}</section>;
}
