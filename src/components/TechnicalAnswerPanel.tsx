import { lazy, memo, Suspense, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useTauriEvents } from "../hooks/useTauriEvents";
import type { KnowledgeSource, QuestionSource, TechnicalAnswerEvent, TechnicalTermination, TechnicalTiming } from "../types";

type Started = Extract<TechnicalAnswerEvent, { state: "answering" }>;
type Answer = {
  start: Started;
  sequence: number;
  status: "answering" | "streaming" | "complete" | "error" | "cancelled";
  markdown: string;
  message?: string;
  model?: string;
  timing?: TechnicalTiming;
  termination?: TechnicalTermination;
  canContinue?: boolean;
  firstReceivedMs?: number;
  firstTextReceivedMs?: number;
  firstEmissionMs?: number;
  sources?: KnowledgeSource[];
};

type Action =
  | { action: "ask"; text: string }
  | { action: "regenerate"; questionId: string }
  | { action: "continue"; generationId: string }
  | { action: "cancel"; generationId: string };

type ClockCorrelation = { offsetMs: number; uncertaintyMs: number };

const loadMarkdown = () => import("./TechnicalMarkdown");
const Markdown = lazy(loadMarkdown);

function isRunning(answer: Answer) {
  return answer.status === "answering" || answer.status === "streaming";
}

const elapsed = (start: number | null | undefined, end: number | null | undefined) =>
  start == null || end == null ? undefined : end - start;

function latencyRows(answer: Answer, rendered: number | undefined, clock: ClockCorrelation | undefined) {
  const timing = answer.timing;
  const audio = timing?.audioTiming;
  const correlatedRender = rendered == null || !clock ? undefined : rendered - clock.offsetMs;
  const bridge = answer.firstReceivedMs == null || !clock ? undefined : answer.firstReceivedMs - clock.offsetMs;
  return [
    ["Speech end to boundary, estimated", elapsed(timing?.speechEndEstimateMs, timing?.transcriptBoundaryMs)],
    ["Speech end to final transcript, estimated", elapsed(timing?.speechEndEstimateMs, timing?.finalTranscriptMs)],
    ["Last-word audio frame age at send", audio?.frameAgeMs],
    ["PCM queue residence", audio?.queueResidenceMs],
    ["Packet resampling", audio?.resamplingMs],
    ["WebSocket send", audio?.websocketSendMs],
    ["Last-word frame sent to final transcript", audio?.lastWordSendToFinalMs],
    ["Final transcript to utterance boundary", elapsed(timing?.finalTranscriptMs, timing?.transcriptBoundaryMs)],
    ["Final transcript to commitment", elapsed(timing?.finalTranscriptMs, timing?.committedMs)],
    ["Candidate to commitment", elapsed(timing?.candidateMs, timing?.committedMs)],
    ["Knowledge retrieval", timing?.retrievalMs],
    ["Commit to provider request", elapsed(timing?.committedMs, timing?.requestStartedMs)],
    ["Prompt construction", elapsed(timing?.promptStartedMs, timing?.promptReadyMs)],
    ["First provider event", elapsed(timing?.requestStartedMs, timing?.firstProviderEventMs)],
    ["Model time to first answer text", elapsed(timing?.requestStartedMs, timing?.firstTextDeltaMs)],
    ["Backend forwarding", elapsed(timing?.firstTextDeltaMs, timing?.firstUsefulEmittedMs)],
    ["Tauri IPC, estimated", elapsed(answer.firstEmissionMs, bridge)],
    ["First answer text receipt to DOM content", elapsed(answer.firstTextReceivedMs, rendered)],
    ["Commit to first content, estimated", elapsed(timing?.committedMs, correlatedRender)],
    ["Speech to first content, estimated", elapsed(timing?.speechEndEstimateMs, correlatedRender)],
    ["Total model generation", elapsed(timing?.requestStartedMs, timing?.completedMs)],
    ["Commit to generation end", elapsed(timing?.committedMs, timing?.completedMs)],
  ] as const;
}

export const TechnicalAnswerPanel = memo(function TechnicalAnswerPanel({ sessionId, resetVersion, readDisplayGeneration, accept, listening, busy,
  questionSource, onQuestionSource, onInspectSource }: {
  sessionId: string;
  resetVersion: number;
  readDisplayGeneration: () => number;
  accept: (event: TechnicalAnswerEvent) => boolean;
  listening: boolean;
  busy: boolean;
  questionSource: QuestionSource;
  onQuestionSource: (source: QuestionSource) => void;
  onInspectSource: (documentId: number) => void;
}) {
  const [answer, setAnswer] = useState<Answer>();
  const [draft, setDraft] = useState("");
  const [error, setError] = useState("");
  const [clock, setClock] = useState<ClockCorrelation>();
  const [firstRendered, setFirstRendered] = useState<number>();
  const current = useRef<Answer | undefined>(undefined);
  const cancelling = useRef<string | undefined>(undefined);
  const answerBody = useRef<HTMLDivElement>(null);
  const renderedGeneration = useRef<string | undefined>(undefined);

  const publish = useCallback((next?: Answer) => {
    current.current = next;
    setAnswer(next);
  }, []);

  useLayoutEffect(() => {
    publish();
    setError("");
    setFirstRendered(undefined);
  }, [publish, resetVersion]);

  useLayoutEffect(() => {
    const existing = current.current;
    if (existing && existing.start.sessionId !== sessionId && isRunning(existing)) {
      publish({ ...existing, status: "cancelled" });
    }
  }, [publish, sessionId]);

  const eventReceived = useCallback((event: TechnicalAnswerEvent) => {
    if (!accept(event)) return;
    const previous = current.current;
    if (event.state === "answering") {
      if (event.sequence !== 0 || (previous && previous.start.displayGeneration === event.displayGeneration
        && previous.start.revision >= event.revision)) return;
      cancelling.current = undefined;
      setError("");
      setFirstRendered(undefined);
      const prior = event.continuedFrom && previous?.start.generationId === event.continuedFrom
        && previous.start.questionId === event.questionId ? previous.markdown : "";
      publish({ start: event, sequence: 0, status: "answering", markdown: prior, sources: prior ? previous?.sources : undefined });
      return;
    }
    if (!previous || (!isRunning(previous) && !(previous.status === "cancelled" && event.state === "cancelled"))
      || event.generationId !== previous.start.generationId
      || event.questionId !== previous.start.questionId || event.revision !== previous.start.revision
      || event.sessionId !== previous.start.sessionId || event.displayGeneration !== previous.start.displayGeneration
      || event.sequence <= previous.sequence) return;
    if (event.generationId === cancelling.current && event.state !== "cancelled") return;
    if (event.state !== "cancelled" && event.sequence !== previous.sequence + 1) {
      publish({ ...previous, status: "error", message: "An answer update was missed. Regenerate to try again." });
      return;
    }

    if (event.state === "sources") {
      publish({ ...previous, sequence: event.sequence, sources: event.sources });
    } else if (event.state === "delta") {
      const receivedAt = performance.now();
      publish({
        ...previous, sequence: event.sequence, status: "streaming", markdown: previous.markdown + event.delta,
        firstReceivedMs: previous.firstReceivedMs ?? receivedAt,
        firstEmissionMs: previous.firstEmissionMs ?? event.emittedAtMs,
        firstTextReceivedMs: previous.firstTextReceivedMs ?? (event.delta.trim() ? receivedAt : undefined),
      });
    } else if (event.state === "cancelled") {
      publish({ ...previous, sequence: event.sequence, status: "cancelled", timing: event.timing, model: event.model, termination: event.termination });
    } else {
      publish({
        ...previous, sequence: event.sequence, status: event.state, model: event.model, timing: event.timing,
        message: event.state === "error" ? event.message : undefined,
        canContinue: event.state === "error" && event.canContinue,
        termination: event.termination,
      });
    }
  }, [accept, publish]);
  useTauriEvents<TechnicalAnswerEvent>("technical-answer", eventReceived);

  useEffect(() => {
    let mounted = true;
    void loadMarkdown().catch(() => undefined);
    async function correlate() {
      let best: ClockCorrelation | undefined;
      for (let sample = 0; sample < 3 && mounted; sample++) {
        const before = performance.now();
        const backendMs = await invoke<number>("technical_clock");
        const after = performance.now();
        if (!Number.isFinite(backendMs)) return;
        const estimate = { offsetMs: (before + after) / 2 - backendMs, uncertaintyMs: (after - before) / 2 };
        if (!best || estimate.uncertaintyMs < best.uncertaintyMs) best = estimate;
      }
      if (mounted) setClock(best);
    }
    void correlate().catch(() => undefined);
    return () => { mounted = false; };
  }, []);

  useLayoutEffect(() => {
    if (!answer || renderedGeneration.current === answer.start.generationId || answer.firstTextReceivedMs == null) return;
    if (!/[\p{L}\p{N}]/u.test(answerBody.current?.textContent ?? "")) return;
    const at = performance.now();
    renderedGeneration.current = answer.start.generationId;
    setFirstRendered(at);
    console.debug("Technical answer first content", {
      generationId: answer.start.generationId, firstDeltaReceivedMs: answer.firstReceivedMs, firstContentRenderedMs: at,
      renderingMs: at - answer.firstTextReceivedMs,
    });
  }, [answer]);

  useEffect(() => {
    if (!answer?.timing) return;
    console.debug("Technical answer end-to-end timings", {
      generationId: answer.start.generationId, model: answer.model, backend: answer.timing,
      assembly: answer.start.assembly, termination: answer.termination,
      frontend: { firstDeltaReceivedMs: answer.firstReceivedMs, firstContentRenderedMs: firstRendered },
      clockUncertaintyMs: clock?.uncertaintyMs, durationsMs: Object.fromEntries(latencyRows(answer, firstRendered, clock)),
    });
  }, [answer, clock, firstRendered]);

  async function submit(action: Action) {
    setError("");
    if (action.action === "cancel") cancelling.current = action.generationId;
    try {
      await invoke("technical_action", { action, sessionId, displayGeneration: readDisplayGeneration() });
      if (action.action === "ask") setDraft(currentDraft => currentDraft.trim() === action.text ? "" : currentDraft);
      if (action.action === "cancel" && current.current?.start.generationId === action.generationId && isRunning(current.current)) {
        publish({ ...current.current, status: "cancelled" });
      }
    } catch (problem) {
      if (action.action === "cancel" && cancelling.current === action.generationId) {
        cancelling.current = undefined;
        if (current.current?.start.generationId === action.generationId && isRunning(current.current)) {
          publish({ ...current.current, status: "error" });
        }
      }
      setError(String(problem));
    }
  }

  const status = answer?.status;
  const statusLabel = status === "answering" ? "Generating…"
    : status === "streaming" ? "Streaming…"
      : status === "complete" ? "Complete"
        : status === "cancelled" ? "Canceled"
          : status === "error" ? "Interrupted" : "";

  return <section className="card panel">
    <div className="section-title">Suggested technical answer</div>
    <form onSubmit={event => {
      event.preventDefault();
      if (draft.trim() && !busy) void submit({ action: "ask", text: draft.trim() });
    }}>
      <label className="technical-control">Manual question
        <input value={draft} maxLength={2400} onChange={event => setDraft(event.target.value)} />
      </label>
      <div className="button-row">
        <button className="primary" type="submit" disabled={busy || !draft.trim()}>Ask</button>
        {answer && <button type="button" disabled={busy} onClick={() => void submit({ action: "regenerate", questionId: answer.start.questionId })}>Regenerate</button>}
        {answer?.status === "error" && answer.canContinue && <button type="button" disabled={busy}
          onClick={() => void submit({ action: "continue", generationId: answer.start.generationId })}>Continue Answer</button>}
        {answer && isRunning(answer) && <button type="button" onClick={() => void submit({ action: "cancel", generationId: answer.start.generationId })}>Cancel answer</button>}
      </div>
    </form>
    <label className="technical-control">Automatic question source
      <select disabled={listening || busy} value={questionSource}
        onChange={event => onQuestionSource(event.target.value as QuestionSource)}>
        <option value="system">System audio</option>
        <option value="microphone">Microphone</option>
        <option value="both">Both</option>
      </select>
    </label>
    {error && <p className="warning" role="alert">{error}</p>}
    {answer && <>
      <p className="source">{answer.start.question}</p>
      <p className="technical-answer-status" role="status">{statusLabel}</p>
      <div ref={answerBody} className="technical-markdown">{answer.markdown && <Suspense
        fallback={<p className="technical-answer">{answer.markdown}</p>}
      ><Markdown text={answer.markdown} /></Suspense>}</div>
      {answer.message && <p className="warning" role="alert">{answer.message}</p>}
      {!!answer.sources?.length && <details className="technical-diagnostics">
        <summary>Answer sources ({answer.sources.length})</summary>
        <ul className="knowledge-list">{answer.sources.map(source => <li key={source.id}>
          {source.documentId == null ? source.title : <button className="knowledge-link"
            onClick={() => onInspectSource(source.documentId!)}>{source.title}</button>}
          <small>{source.id} · {source.locator}</small>
        </li>)}</ul>
      </details>}
      <details className="technical-diagnostics">
        <summary>Latency diagnostics</summary>
        {answer.model && <p className="source">{answer.model} · {answer.start.origin}</p>}
        {answer.start.assembly && <dl>
          <div><dt>Assembly decision</dt><dd>{answer.start.assembly.decision.replaceAll("_", " ")}</dd></div>
          <div><dt>Boundary</dt><dd>{answer.start.assembly.boundaries.map(reason => reason.replaceAll("_", " ")).join(", ") || "Manual submission"}</dd></div>
          <div><dt>Utterance IDs</dt><dd className="technical-identifiers">{answer.start.assembly.utteranceIds.join(", ") || "—"}</dd></div>
          <div><dt>Segment IDs</dt><dd className="technical-identifiers">{answer.start.assembly.segmentIds.join(", ") || "—"}</dd></div>
        </dl>}
        {answer.termination && <dl>
          <div><dt>Termination</dt><dd>{answer.termination.reason.replaceAll("_", " ")}</dd></div>
          {answer.termination.httpStatus != null && <div><dt>HTTP status</dt><dd>{answer.termination.httpStatus}</dd></div>}
          {answer.termination.incompleteReason && <div><dt>Provider incomplete reason</dt><dd>{answer.termination.incompleteReason}</dd></div>}
          {answer.termination.cancellationReason && <div><dt>Cancellation</dt><dd>{answer.termination.cancellationReason.replaceAll("_", " ")}</dd></div>}
          <div><dt>Request attempts</dt><dd>{answer.termination.attempts}</dd></div>
          <div><dt>Input / output / reasoning tokens</dt><dd>{answer.termination.usage.inputTokens ?? "—"} / {answer.termination.usage.outputTokens ?? "—"} / {answer.termination.usage.reasoningTokens ?? "—"}</dd></div>
        </dl>}
        {answer.timing?.audioTiming && <p className="source">{answer.timing.audioTiming.deviceClock ? "WASAPI packet clock" : "Packet-read time estimate"}</p>}
        {clock && <p className="source">IPC clock correlation ±{clock.uncertaintyMs.toFixed(1)} ms</p>}
        <dl>{latencyRows(answer, firstRendered, clock).map(([label, duration]) =>
          <div key={label}><dt>{label}</dt><dd>{duration == null ? "—" : duration.toFixed(1) + " ms"}</dd></div>)}</dl>
      </details>
    </>}
  </section>;
});
