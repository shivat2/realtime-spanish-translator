export function TranslationPanel({ source, translation, loading }: { source?: string; translation?: string; loading: boolean }) {
  return <section className="card panel"><div className="section-title">English translation</div>{loading ? <p className="placeholder">Translating completed utterance…</p> : source ? <><p className="source">{source}</p><p>{translation || "Translation unavailable."}</p></> : <p className="placeholder">The latest completed utterance will be translated here.</p>}</section>;
}
