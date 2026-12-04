import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { useTauriEvents } from "../hooks/useTauriEvents";
import type { KnowledgeSource } from "../types";

type Collection = { id: number; name: string };
type Document = { id: number; title: string; kind: string; path: string | null; modifiedMs: number | null;
  contentHash: string; indexStatus: string; chunkCount: number; embeddingModels: string | null; collectionIds: number[] };
type Project = { id: number | null; collectionId: number; name: string; description: string; aliases?: string[] };
type Fact = { id: number | null; projectId: number; category: string; label: string; value: string; status: string;
  verified: boolean; documentId: number | null; locator: string; conflict: boolean };
type Selection = { collectionIds: number[]; shareContext: boolean; semantic: boolean;
  topK: number; similarity: number; budget: number };
type Library = { collections: Collection[]; documents: Document[]; projects: Project[]; facts: Fact[]; selection: Selection; legacySelection?: boolean };
type Chunk = { heading: string; locator: string; body: string };
type Progress = { id: string; stage: "scanning" | "indexing" | "complete" | "cancelled" | "failed";
  total: number; indexed: number; unchanged: number; skipped: number; errors: number; embeddingFallbacks: number };
type Preview = { evidence: { source: KnowledgeSource; text: string; state?: { status: string; verified: boolean; conflict: boolean } }[];
  contextTokens: number; durationMs: number; mode: string };
type Mutation = { action: string; [key: string]: unknown };
type Mutate = (request: Mutation) => Promise<boolean>;

const defaults: Selection = { collectionIds: [], shareContext: false, semantic: false, topK: 5, similarity: 0.32, budget: 2000 };
const categories = ["technology", "architecture", "implementation", "challenge", "decision", "testing", "result", "status"];
const statuses = ["completed", "in_progress", "planned", "unverified"];
const names: Record<string, string> = { pdf: "PDF", code: "Source code", markdown: "Markdown", text: "Plain text", job: "Job description" };
const label = (value: string) => value.replaceAll("_", " ");
const inProgress = (progress?: Progress) => progress?.stage === "scanning" || progress?.stage === "indexing";

function Collections({ collections, selected, onChange }: {
  collections: Collection[]; selected: number[]; onChange: (ids: number[]) => void;
}) {
  return <div className="knowledge-checks">{collections.map(({ id, name }) => <label className="knowledge-check" key={id}>
    <input type="checkbox" checked={selected.includes(id)}
      onChange={event => onChange(event.target.checked ? [...selected, id] : selected.filter(value => value !== id))} />{name}
  </label>)}</div>;
}

export function KnowledgeBase({ active, inspectId }: {
  active: boolean; inspectId?: number;
}) {
  const [library, setLibrary] = useState<Library>();
  const [selection, setSelection] = useState<Selection>(defaults);
  const [progress, setProgress] = useState<Progress>();
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState("");
  const [saved, setSaved] = useState("");
  const [collectionId, setCollectionId] = useState(0);
  const [collectionName, setCollectionName] = useState("");
  const [embed, setEmbed] = useState(false);
  const [title, setTitle] = useState("");
  const [paste, setPaste] = useState("");
  const [kind, setKind] = useState("job");
  const [query, setQuery] = useState("");
  const [kindFilter, setKindFilter] = useState("");
  const [preview, setPreview] = useState<Preview>();
  const [previewBusy, setPreviewBusy] = useState(false);
  const [searchDocuments, setSearchDocuments] = useState("");
  const [rowLimit, setRowLimit] = useState(25);
  const [openDocument, setOpenDocument] = useState<{ id: number; chunks: Chunk[]; collectionIds: number[] }>();

  const refresh = useCallback(async () => {
    const data = await invoke<Library>("knowledge_library");
    setLibrary(data);
    setCollectionId(current => data.collections.some(item => item.id === current) ? current : data.collections[0]?.id ?? 0);
    return data;
  }, []);

  useEffect(() => {
    if (!active) return;
    let ignore = false;
    setSaved("");
    setSelection(defaults);
    setPreview(undefined);
    void refresh().then(data => { if (!ignore) setSelection(data.selection); })
      .catch(cause => { if (!ignore) setError(String(cause)); });
    return () => { ignore = true; };
  }, [active, refresh]);

  useTauriEvents<Progress>("knowledge-progress", useCallback(event => {
    setProgress(event);
    if (!inProgress(event)) void refresh().catch(cause => setError(String(cause)));
  }, [refresh]));

  const inspect = useCallback(async (id: number) => {
    try {
      const chunks = await invoke<Chunk[]>("knowledge_document", { documentId: id, offset: 0 });
      setOpenDocument({ id, chunks, collectionIds: library?.documents.find(item => item.id === id)?.collectionIds ?? [] });
    } catch (cause) { setError(String(cause)); }
  }, [library]);

  useEffect(() => {
    if (active && inspectId && library) void inspect(inspectId);
  }, [active, inspectId, library, inspect]);

  const mutate: Mutate = async request => {
    setError("");
    setSubmitting(true);
    try {
      const id = await invoke<string | null>("knowledge_mutate", { request });
      if (!id && request.action !== "cancel") await refresh();
      return true;
    } catch (cause) {
      setError(String(cause));
      return false;
    } finally { setSubmitting(false); }
  };

  const saveSelection = async () => {
    setSaved("");
    setError("");
    try {
      await invoke("knowledge_select", { selection });
      const data = await refresh();
      setSelection(data.selection);
      setSaved("Selection saved.");
    } catch (cause) { setError(String(cause)); }
  };

  const retrieve = async () => {
    setPreviewBusy(true);
    setPreview(undefined);
    setError("");
    try {
      setPreview(await invoke<Preview>("knowledge_search", {
        query: query.trim(),
        selection,
        filter: { kind: kindFilter || null },
      }));
    } catch (cause) { setError(String(cause)); }
    finally { setPreviewBusy(false); }
  };

  const working = submitting || inProgress(progress);
  const currentCollection = library?.collections.find(item => item.id === collectionId);
  const documents = library?.documents.filter(item => item.title.toLowerCase().includes(searchDocuments.toLowerCase())) ?? [];
  const inspected = library?.documents.find(item => item.id === openDocument?.id);
  const unsaved = library && JSON.stringify(selection) !== JSON.stringify(library.selection);

  return <section className="knowledge" aria-label="Knowledge Base" hidden={!active}>
    <section className="card">
      <h2>Knowledge Base</h2>
      <p className="source">Documents stay on this device by default. Choose which collections a session may use and which text may be sent to OpenAI.</p>
      {error && <p className="warning" role="alert">{error}</p>}
      <h3>Technical answer knowledge settings</h3>
      <p className="source">Saved settings apply to current and future Technical English sessions, including after restart.</p>
      {library?.legacySelection && <p className="notice">Confirm and save your selection once to replace the previous per-session settings.</p>}
      <Collections collections={library?.collections ?? []} selected={selection.collectionIds}
        onChange={collectionIds => setSelection(current => ({ ...current, collectionIds }))} />
      <label className="knowledge-check"><input type="checkbox" checked={selection.shareContext}
        onChange={event => setSelection(current => ({ ...current, shareContext: event.target.checked }))} />
        Send matched excerpts and project facts to OpenAI for relevant answers</label>
      <label className="knowledge-check"><input type="checkbox" checked={selection.semantic}
        onChange={event => setSelection(current => ({ ...current, semantic: event.target.checked }))} />
        Send eligible questions and searches to OpenAI embeddings when matching vectors exist</label>
      <div className="knowledge-grid">
        <label>Results<input type="number" min={1} max={12} value={selection.topK}
          onChange={event => setSelection(current => ({ ...current, topK: Number(event.target.value) }))} /></label>
        <label>Minimum similarity<input type="number" min={0} max={1} step={0.05} value={selection.similarity}
          onChange={event => setSelection(current => ({ ...current, similarity: Number(event.target.value) }))} /></label>
        <label>Context token budget<input type="number" min={256} max={6000} value={selection.budget}
          onChange={event => setSelection(current => ({ ...current, budget: Number(event.target.value) }))} /></label>
      </div>
      <div className="button-row"><button type="button" disabled={!library} onClick={() => void saveSelection()}>Save knowledge settings</button>
        {unsaved ? <span>Unsaved changes</span> : saved && <span role="status">{saved}</span>}</div>
    </section>

    <section className="card">
      <h3>Import and collections</h3>
      <div className="knowledge-grid">
        <label>Import into<select value={collectionId} onChange={event => setCollectionId(Number(event.target.value))}>
          {!collectionId && <option value={0}>Choose or create a collection</option>}
          {library?.collections.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
        </select></label>
        <label>Collection name<input value={collectionName} maxLength={120} onChange={event => setCollectionName(event.target.value)} /></label>
      </div>
      <div className="button-row">
        <button disabled={!collectionName.trim() || submitting} onClick={() => void mutate({ action: "save_collection", name: collectionName }).then(ok => { if (ok) setCollectionName(""); })}>Create collection</button>
        <button disabled={!currentCollection || !collectionName.trim() || submitting}
          onClick={() => void mutate({ action: "save_collection", id: collectionId, name: collectionName }).then(ok => { if (ok) setCollectionName(""); })}>Rename selected</button>
        <button disabled={!currentCollection || working} onClick={() => {
          if (window.confirm("Delete this collection and its project records? Imported documents will remain in the library.")) {
            void mutate({ action: "delete_collection", id: collectionId }).then(ok => {
              if (ok) setSelection(current => ({ ...current, collectionIds: current.collectionIds.filter(id => id !== collectionId) }));
            });
          }
        }}>Delete selected collection</button>
      </div>
      <label className="knowledge-check"><input type="checkbox" checked={embed}
        onChange={event => setEmbed(event.target.checked)} />Send standalone document chunks to OpenAI to build semantic embeddings</label>
      <div className="button-row">
        <button className="primary" disabled={!collectionId || working} onClick={() => void mutate({ action: "import_files", collectionId, embed })}>Import files</button>
        <button disabled={!collectionId || working} onClick={() => void mutate({ action: "import_folder", collectionId })}>Import repository or folder</button>
      </div>
      <p className="source">Folder imports use local keyword indexing and respect ignore rules. Review standalone documents before enabling embeddings.</p>
      <details>
        <summary>Paste a job description or notes</summary>
        <form onSubmit={event => {
          event.preventDefault();
          void mutate({ action: "paste", title, text: paste, kind, collectionId, embed }).then(ok => {
            if (ok) { setTitle(""); setPaste(""); }
          });
        }}>
          <div className="knowledge-grid"><label>Title<input required maxLength={200} value={title}
            onChange={event => setTitle(event.target.value)} /></label>
            <label>Document type<select value={kind} onChange={event => setKind(event.target.value)}>
              <option value="job">Job description</option><option value="markdown">Markdown</option><option value="text">Plain text</option>
            </select></label></div>
          <label>Content<textarea required rows={5} maxLength={200000} value={paste} onChange={event => setPaste(event.target.value)} /></label>
          <button type="submit" disabled={!collectionId || working || !title.trim() || !paste.trim()}>Index text</button>
        </form>
      </details>
      {progress && <div className="knowledge-progress" role="status">
        <strong>Indexing {progress.stage}</strong>
        {progress.total > 0 && <progress aria-label="Documents processed" max={progress.total}
          value={progress.indexed + progress.unchanged + progress.skipped + progress.errors} />}
        <span>{progress.indexed} indexed · {progress.unchanged} unchanged · {progress.skipped} skipped · {progress.errors} errors</span>
        {progress.embeddingFallbacks > 0 && <span>{progress.embeddingFallbacks} used keyword-only indexing after an embedding failure.</span>}
        {inProgress(progress) && <button disabled={submitting} onClick={() => void mutate({ action: "cancel", jobId: progress.id })}>Cancel indexing</button>}
      </div>}
    </section>

    <section className="card">
      <h3>Search preview</h3>
      <p className="source">Preview uses the collections selected above, including unsaved changes.</p>
      <form onSubmit={event => { event.preventDefault(); if (query.trim()) void retrieve(); }}>
        <label>Search query<input value={query} maxLength={2400} onChange={event => setQuery(event.target.value)} /></label>
        <label>Document type<select value={kindFilter} onChange={event => setKindFilter(event.target.value)}>
          <option value="">All sources</option>
          {Object.entries(names).map(([value, name]) => <option key={value} value={value}>{name}</option>)}
        </select></label>
        <div className="button-row"><button type="submit" disabled={previewBusy || !query.trim() || !selection.collectionIds.length}>
          {previewBusy ? "Searching…" : "Preview retrieval"}</button></div>
      </form>
      {preview && <><p className="source">{label(preview.mode || "keyword")} · {preview.durationMs.toFixed(1)} ms · {preview.contextTokens} estimated context tokens</p>
        {!preview.evidence.length && <p className="source">No matching evidence.</p>}
        {preview.evidence.map(item => <details key={item.source.id} open>
          <summary>{item.source.title} · {item.source.locator}</summary>
          {item.state && <small>{label(item.state.status)} · {item.state.conflict ? "conflicting facts" : item.state.verified ? "verified by user" : "unverified by user"}</small>}
          <pre>{item.text}</pre>
        </details>)}</>}
    </section>

    <section className="card">
      <h3>Documents</h3>
      <label>Filter by title<input value={searchDocuments} onChange={event => { setSearchDocuments(event.target.value); setRowLimit(25); }} /></label>
      {!documents.length && <p className="source">No imported documents match.</p>}
      <ul className="knowledge-list">{documents.slice(0, rowLimit).map(document => <li key={document.id}>
        <button className="knowledge-link" onClick={() => void inspect(document.id)}>{document.title}</button>
        <small>{names[document.kind] ?? document.kind} · {document.chunkCount} chunks · {document.embeddingModels ?? "keyword only"}</small>
        <div className="button-row">
          {document.path && <button disabled={working || !collectionId}
            onClick={() => void mutate({ action: "reindex", documentId: document.id, collectionId: document.collectionIds[0] ?? collectionId, embed })}>Reindex</button>}
          <button disabled={working} onClick={() => {
            if (window.confirm("Delete this document and its local index? The source file will remain on disk.")) {
              void mutate({ action: "delete_document", id: document.id }).then(ok => {
                if (ok) setOpenDocument(current => current?.id === document.id ? undefined : current);
              });
            }
          }}>Delete document</button>
        </div>
      </li>)}</ul>
      {rowLimit < documents.length && <button onClick={() => setRowLimit(current => current + 25)}>Show more documents</button>}
      {inspected && openDocument && <div className="knowledge-inspection" aria-label="Document inspection">
        <div className="panel-heading"><h4>{inspected.title}</h4><button onClick={() => setOpenDocument(undefined)}>Close inspection</button></div>
        <p className="source">{inspected.indexStatus} · {inspected.contentHash.slice(0, 12)}
          {inspected.modifiedMs != null ? " · " + new Date(inspected.modifiedMs).toLocaleString() : ""}</p>
        {inspected.path && <p className="source knowledge-path">{inspected.path}</p>}
        <Collections collections={library?.collections ?? []} selected={openDocument.collectionIds}
          onChange={collectionIds => setOpenDocument(current => current && { ...current, collectionIds })} />
        <button disabled={working} onClick={() => void mutate({ action: "set_document_collections",
          documentId: inspected.id, collectionIds: openDocument.collectionIds })}>Save document collections</button>
        {openDocument.chunks.map((chunk, index) => <details key={index} open={index === 0}>
          <summary>{chunk.heading || "Excerpt"} · {chunk.locator}</summary><pre>{chunk.body}</pre>
        </details>)}
        {openDocument.chunks.length < inspected.chunkCount && <button onClick={async () => {
          try {
            const chunks = await invoke<Chunk[]>("knowledge_document", { documentId: inspected.id, offset: openDocument.chunks.length });
            setOpenDocument(current => current?.id === inspected.id ? { ...current, chunks: [...current.chunks, ...chunks] } : current);
          } catch (cause) { setError(String(cause)); }
        }}>Load more excerpts</button>}
      </div>}
    </section>
    <Projects library={library} collectionId={collectionId} mutate={mutate} busy={submitting} />
  </section>;
}

function Projects({ library, collectionId, mutate, busy }: { library?: Library; collectionId: number; mutate: Mutate; busy: boolean }) {
  const [draft, setDraft] = useState<Project>();
  const [fact, setFact] = useState<Fact>();
  const project = draft ?? { id: null, collectionId, name: "", description: "" };
  const update = (change: Partial<Project>) => setDraft({ ...project, ...change });
  return <section className="card">
    <h3>Projects and facts</h3>
    <form onSubmit={event => {
      event.preventDefault();
      void mutate({ action: "save_project", project }).then(ok => { if (ok) setDraft(undefined); });
    }}>
      <label>Project name<input required maxLength={120} value={project.name} onChange={event => update({ name: event.target.value })} /></label>
      <label>Project aliases (one per line)<textarea rows={2} value={project.aliases?.join("\n") ?? ""}
        onChange={event => update({ aliases: event.target.value.split("\n") })} /></label>
      <label>Description<textarea rows={2} maxLength={2000} value={project.description} onChange={event => update({ description: event.target.value })} /></label>
      <label>Project collection<select value={project.collectionId} onChange={event => update({ collectionId: Number(event.target.value) })}>
        <option value={0}>Choose collection</option>
        {library?.collections.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
      </select></label>
      <div className="button-row"><button type="submit" disabled={!project.collectionId || !project.name.trim() || busy}>{project.id ? "Save project" : "Add project"}</button>
        {draft && <button type="button" onClick={() => setDraft(undefined)}>Clear editor</button>}</div>
    </form>
    <ul className="knowledge-list">{library?.projects.map(item => <li key={item.id}>
      <strong>{item.name}</strong><p className="source">{item.description}</p>
      <div className="button-row"><button onClick={() => setDraft(item)}>Edit project</button>
        <button onClick={() => item.id && setFact({ id: null, projectId: item.id, category: "architecture", label: "",
          value: "", status: "unverified", verified: false, documentId: null, locator: "", conflict: false })}>New fact</button>
        <button disabled={busy} onClick={() => {
          if (window.confirm("Delete this project and all of its facts?")) void mutate({ action: "delete_project", id: item.id });
        }}>Delete project</button></div>
      {library.facts.filter(value => value.projectId === item.id).map(value => <div key={value.id} className="knowledge-fact">
        <strong>{value.label}</strong> <small>{label(value.category)} · {label(value.status)} · {value.verified ? "verified by user" : "unverified by user"}</small>
        {value.conflict && <p className="warning">Conflicting value or status for this fact.</p>}
        <p>{value.value}</p>
        <div className="button-row"><button onClick={() => setFact(value)}>Edit fact</button>
          <button disabled={busy} onClick={() => {
            if (window.confirm("Delete this project fact?")) void mutate({ action: "delete_fact", id: value.id });
          }}>Delete fact</button></div>
      </div>)}
    </li>)}</ul>
    {fact && <form className="knowledge-inspection" onSubmit={event => {
      event.preventDefault();
      void mutate({ action: "save_fact", fact }).then(ok => { if (ok) setFact(undefined); });
    }}>
      <h4>{fact.id ? "Edit fact" : "New fact"} · {library?.projects.find(item => item.id === fact.projectId)?.name}</h4>
      <div className="knowledge-grid"><label>Category<select value={fact.category} onChange={event => setFact({ ...fact, category: event.target.value })}>
        {categories.map(value => <option key={value} value={value}>{label(value)}</option>)}
      </select></label><label>Status<select value={fact.status} onChange={event => setFact({ ...fact, status: event.target.value })}>
        {statuses.map(value => <option key={value} value={value}>{label(value)}</option>)}
      </select></label></div>
      <label>Fact label<input required maxLength={160} value={fact.label} onChange={event => setFact({ ...fact, label: event.target.value })} /></label>
      <label>Fact value<textarea required maxLength={2400} rows={3} value={fact.value}
        onChange={event => setFact({ ...fact, value: event.target.value })} /></label>
      <label>Supporting document<select value={fact.documentId ?? ""} onChange={event => setFact({ ...fact, documentId: Number(event.target.value) || null })}>
        <option value="">None selected</option>{library?.documents.map(item => <option key={item.id} value={item.id}>{item.title}</option>)}
      </select></label>
      <label>Source location<input maxLength={200} value={fact.locator} onChange={event => setFact({ ...fact, locator: event.target.value })} /></label>
      <label className="knowledge-check"><input type="checkbox" checked={fact.verified} onChange={event => setFact({ ...fact, verified: event.target.checked })} />I verified this fact</label>
      <div className="button-row"><button type="submit" disabled={!fact.label.trim() || !fact.value.trim() || busy}>Save fact</button>
        <button type="button" onClick={() => setFact(undefined)}>Close fact editor</button></div>
    </form>}
  </section>;
}
