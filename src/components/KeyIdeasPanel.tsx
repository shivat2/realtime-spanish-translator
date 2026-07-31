export function KeyIdeasPanel({ ideas, loading }: { ideas?: string[]; loading: boolean }) {
  return <section className="card panel"><div className="section-title">Key ideas</div>{ideas?.length ? <ul className="key-ideas">{ideas.map((idea, index) => <li key={`${index}-${idea}`}>{idea}</li>)}</ul> : loading ? <p className="placeholder">Finding key ideas…</p> : <p className="placeholder">Short ideas to support the answer will appear here.</p>}</section>;
}
