import type { AssistantResult } from "../types";

type Props = { result?: AssistantResult; loading: boolean; onCopy: () => void; onRegenerate: () => void; onShorter: () => void; onFormal: () => void; onSaid: () => void };
export function ReplyPanel({ result, loading, onCopy, onRegenerate, onShorter, onFormal, onSaid }: Props) {
  const disabled = loading || !result;
  return <section className="card panel reply"><div className="section-title">Suggested Spanish response</div>{loading ? <p className="placeholder">Generating a response…</p> : result ? <><p className="reply-spanish">{result.suggestedReplySpanish}</p><p className="reply-english">{result.suggestedReplyEnglish}</p>{result.needsUserInformation && <p className="notice">{result.questionForUser}</p>}</> : <p className="placeholder">A concise reply suggestion will appear here.</p>}<div className="button-grid"><button className="primary" onClick={onCopy} disabled={disabled}>Copy Spanish</button><button onClick={onRegenerate} disabled={disabled}>Regenerate</button><button onClick={onShorter} disabled={disabled}>Shorter</button><button onClick={onFormal} disabled={disabled}>More formal</button><button onClick={onSaid} disabled={disabled}>I said this</button></div></section>;
}
