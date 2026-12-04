import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import App from "./App";
import { defaultSettings } from "./types";

const tauri = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: tauri.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: tauri.listen }));
vi.mock("@tauri-apps/plugin-clipboard-manager", () => ({ writeText: vi.fn() }));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.resetAllMocks();
});

it("keeps the microphone opt-in, separates simultaneous transcripts, and fences old capture events", async () => {
  const listeners = new Map<string, (event: { payload: unknown }) => void>();
  tauri.listen.mockImplementation(async (name: string, handler: (event: { payload: unknown }) => void) => {
    listeners.set(name, handler);
    return () => listeners.delete(name);
  });
  let generation = 0;
  let captureId = "";
  tauri.invoke.mockImplementation(async (name, args) => {
    switch (name) {
      case "get_audio_devices":
        return args.source === "system"
          ? [{ id: "headphones", name: "Headphones", isDefault: true }]
          : [{ id: "usb-mic", name: "USB mic", isDefault: true }];
      case "load_settings": return defaultSettings;
      case "get_configuration_status": return { deepgramAvailable: true, openaiAvailable: true };
      case "technical_clock": return performance.now();
      case "clear_conversation": return { displayGeneration: ++generation, status: "idle" };
      case "start_listening":
        captureId = args.request.captureId;
        return { displayGeneration: ++generation };
      case "stop_listening": return;
      default: throw new Error("Unexpected command " + name);
    }
  });
  const emit = (name: string, payload: unknown) => act(() => listeners.get(name)?.({ payload }));

  render(<App />);
  await screen.findByText("Headphones (Default)");
  fireEvent.change(screen.getByLabelText("Session mode"), { target: { value: "technical" } });
  const microphone = await screen.findByLabelText("Microphone") as HTMLSelectElement;
  expect(microphone.value).toBe("");
  fireEvent.change(microphone, { target: { value: "usb-mic" } });
  const source = screen.getByLabelText("Automatic question source") as HTMLSelectElement;
  expect(source.value).toBe("system");
  fireEvent.change(source, { target: { value: "both" } });
  fireEvent.click(screen.getByRole("button", { name: "Start listening" }));
  const stop = await screen.findByRole("button", { name: "Stop listening" }) as HTMLButtonElement;
  await waitFor(() => expect(stop.disabled).toBe(false));
  expect(tauri.invoke).toHaveBeenCalledWith("start_listening", {
    request: expect.objectContaining({
      mode: "technical", deviceId: "headphones", microphoneDeviceId: "usb-mic",
      settings: expect.objectContaining({ technical: expect.objectContaining({ questionSource: "both" }) }),
    }),
  });

  const transcript = { captureId, displayGeneration: generation, start: 0, duration: 1 };
  emit("transcript-interim", { ...transcript, source: "system", text: "What is" });
  emit("transcript-interim", { ...transcript, source: "microphone", text: "I have a follow-up" });
  emit("transcript-final", { ...transcript, source: "system", text: "What is backpressure?" });
  expect(screen.getByText("I have a follow-up").textContent).toBe("Microphone I have a follow-up");
  expect(screen.getByText("What is backpressure?").textContent).toBe("System What is backpressure?");
  expect(screen.queryByText("What is")).toBeNull();

  const answer = { sessionId: captureId, displayGeneration: generation, questionId: "queue", generationId: "g2", emittedAtMs: performance.now(), revision: 2 };
  emit("technical-answer", { ...answer, sequence: 0, state: "answering", question: "What is backpressure?", origin: "system" });
  emit("technical-answer", { ...answer, sequence: 1, state: "delta", delta: "Apply a rate limit upstream." });
  emit("technical-answer", { ...answer, generationId: "old", revision: 1, sequence: 2, state: "delta", delta: "Stale" });
  expect(screen.getByText("Apply a rate limit upstream.")).toBeTruthy();
  expect(screen.queryByText("Stale")).toBeNull();

  emit("audio-connection", { captureId, source: "system", status: "reconnecting" });
  emit("capture-state", { captureId, source: "system", state: "capturing", format: "PCM" });
  expect(screen.getByText("Audio capture active")).toBeTruthy();
  expect(screen.getByText("Screen capture off")).toBeTruthy();
  emit("capture-stopped", { captureId: "previous-capture" });
  expect(screen.getByRole("button", { name: "Stop listening" })).toBeTruthy();
  emit("capture-stopped", { captureId });
  await screen.findByRole("button", { name: "Start listening" });
  expect(screen.getByText("Audio capture off")).toBeTruthy();
  emit("transcript-final", { ...transcript, source: "microphone", text: "Late transcript" });
  expect(screen.queryByText("Late transcript")).toBeNull();
});

it("saves the window preferences and restores the persisted choices on reload", async () => {
  let saved = defaultSettings;
  const unavailable = { fromEnvironment: false, inWindows: false, windowsError: null };
  tauri.listen.mockResolvedValue(() => undefined);
  tauri.invoke.mockImplementation(async (name, args) => {
    switch (name) {
      case "get_audio_devices": return [];
      case "get_configuration_status": return {
        deepgramAvailable: false, openaiAvailable: false,
        deepgramCredential: unavailable, openaiCredential: unavailable,
      };
      case "load_settings": return saved;
      case "save_settings": saved = args.settings; return;
      default: throw new Error("Unexpected command " + name);
    }
  });
  render(<App />);
  await screen.findByText(/Deepgram API key is missing/);
  fireEvent.click(screen.getByRole("button", { name: "Open settings" }));
  for (const name of ["Show in taskbar", "Minimize to tray", "Always on top"]) {
    const checkbox = screen.getByRole("checkbox", { name }) as HTMLInputElement;
    expect(checkbox.checked).toBe(true);
    fireEvent.click(checkbox);
  }
  fireEvent.click(screen.getByRole("button", { name: "Save settings" }));
  await waitFor(() => expect(screen.queryByRole("checkbox", { name: "Show in taskbar" })).toBeNull());
  expect(tauri.invoke).toHaveBeenCalledWith("save_settings", {
    settings: expect.objectContaining({ showInTaskbar: false, minimizeToTray: false, alwaysOnTop: false }),
  });
  cleanup();
  render(<App />);
  await screen.findByText(/Deepgram API key is missing/);
  fireEvent.click(screen.getByRole("button", { name: "Open settings" }));
  for (const name of ["Show in taskbar", "Minimize to tray", "Always on top"]) {
    expect((screen.getByRole("checkbox", { name }) as HTMLInputElement).checked).toBe(false);
  }
});

it("renders a delayed mock provider's Markdown, code and math before its completion event", async () => {
  const listeners = new Map<string, (event: { payload: unknown }) => void>();
  tauri.listen.mockImplementation(async (name, handler) => {
    listeners.set(name, handler);
    return () => listeners.delete(name);
  });
  let completed = false;
  let activeEvent: Record<string, unknown> = {};
  const timings = { committedMs: 0, requestStartedMs: 0, firstTextDeltaMs: 20, firstEmittedMs: 20, completedMs: 80 };
  const emit = (payload: Record<string, unknown>) => listeners.get("technical-answer")?.({ payload: { ...activeEvent, ...payload } });
  tauri.invoke.mockImplementation(async (name, args) => {
    switch (name) {
      case "get_audio_devices": return [];
      case "load_settings": return defaultSettings;
      case "get_configuration_status": return { deepgramAvailable: false, openaiAvailable: true };
      case "clear_conversation": return { displayGeneration: 1 };
      case "technical_clock": return performance.now();
      case "technical_action": {
        if (args.action.action !== "ask") return;
        activeEvent = { sessionId: args.sessionId, displayGeneration: args.displayGeneration, generationId: "run", questionId: "q", revision: 1, emittedAtMs: 20 };
        emit({ state: "answering", sequence: 0, question: args.action.text, origin: "manual" });
        setTimeout(() => emit({ state: "delta", sequence: 1, delta: "A **neural network** learns from data.\n\nAn activation is \\(a=" }), 20);
        setTimeout(() => emit({ state: "delta", sequence: 2, delta: "f(z)\\).\n\n$$\ny=f(x)\n$$\n\n```python\nreturn x\n```" }), 40);
        setTimeout(() => {
          completed = true;
          emit({ state: "complete", sequence: 3, timing: timings, model: "mock" });
        }, 80);
        return;
      }
      default: throw new Error("Unexpected command " + name);
    }
  });

  const view = render(<App />);
  fireEvent.change(screen.getByLabelText("Session mode"), { target: { value: "technical" } });
  const input = await screen.findByLabelText("Manual question");
  // The provider clock is virtual. Resolve the lazy renderer on the real module
  // loader before asserting its markup at a specific provider tick.
  await import("./components/TechnicalMarkdown");
  vi.useFakeTimers();
  fireEvent.change(input, { target: { value: "What is a neural network?" } });
  await act(() => fireEvent.click(screen.getByRole("button", { name: "Ask" })));
  expect(screen.getByText("What is a neural network?")).toBeTruthy();
  expect(screen.getByText("Generating…")).toBeTruthy();
  await act(() => vi.advanceTimersByTimeAsync(20));
  expect(screen.getByText("neural network", { selector: "strong" })).toBeTruthy();
  expect(screen.getByText("Streaming…")).toBeTruthy();
  expect(completed).toBe(false);
  await act(() => vi.advanceTimersByTimeAsync(20));
  expect(view.container.querySelectorAll(".katex")).toHaveLength(2);
  expect(view.container.querySelector("code.hljs .hljs-keyword")?.textContent).toBe("return");
  expect(completed).toBe(false);
  await act(() => vi.advanceTimersByTimeAsync(40));
  expect(completed).toBe(true);
  expect(screen.getByText("Complete")).toBeTruthy();
  expect(tauri.invoke).toHaveBeenCalledWith("technical_action", expect.objectContaining({
    action: { action: "ask", text: "What is a neural network?" }, displayGeneration: 1,
  }));
});

it("retains partial text after cancel or failure and rejects deltas from older generations", async () => {
  const listeners = new Map<string, (event: { payload: unknown }) => void>();
  tauri.listen.mockImplementation(async (name, handler) => {
    listeners.set(name, handler);
    return () => listeners.delete(name);
  });
  let sessionId = "";
  tauri.invoke.mockImplementation(async (name, args) => {
    switch (name) {
      case "get_audio_devices": return [];
      case "load_settings": return defaultSettings;
      case "get_configuration_status": return { deepgramAvailable: false, openaiAvailable: true };
      case "clear_conversation": return { displayGeneration: 1 };
      case "technical_clock": return performance.now();
      case "technical_action": sessionId = args.sessionId; return;
      default: throw new Error("Unexpected command " + name);
    }
  });
  const emit = (revision: number, sequence: number, payload: Record<string, unknown>) => act(() =>
    listeners.get("technical-answer")?.({ payload: {
      sessionId, revision, sequence, emittedAtMs: performance.now(), displayGeneration: 1, questionId: "q", generationId: "g" + revision, ...payload,
    } }));
  render(<App />);
  fireEvent.change(screen.getByLabelText("Session mode"), { target: { value: "technical" } });
  const input = await screen.findByLabelText("Manual question");
  fireEvent.change(input, { target: { value: "A question" } });
  fireEvent.click(screen.getByRole("button", { name: "Ask" }));
  emit(1, 0, { state: "answering", question: "A question", origin: "manual" });
  emit(1, 1, { state: "delta", delta: "First visible prefix." });
  fireEvent.click(screen.getByRole("button", { name: "Cancel answer" }));
  emit(1, 2, { state: "delta", delta: " Ignored after clicking cancel." });
  await screen.findByText("Canceled");
  expect(screen.getByText("First visible prefix.")).toBeTruthy();
  expect(screen.queryByText(/Ignored after/)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Regenerate" }));
  expect(tauri.invoke).toHaveBeenCalledWith("technical_action", expect.objectContaining({ action: { action: "regenerate", questionId: "q" } }));
  emit(2, 0, { state: "answering", question: "A question", origin: "regenerate" });
  emit(1, 3, { state: "delta", delta: "Previous generation" });
  emit(2, 1, { state: "delta", delta: "Second visible prefix." });
  emit(2, 2, { state: "error", timing: {}, model: "mock", message: "Provider stream ended.", canContinue: true,
    termination: { reason: "max_output_tokens", usage: { outputTokens: 2400, reasoningTokens: 700 }, attempts: 1 } });
  expect(screen.getByText("Second visible prefix.")).toBeTruthy();
  expect(screen.queryByText(/Previous generation/)).toBeNull();
  expect(screen.getByRole("alert").textContent).toBe("Provider stream ended.");
  expect(screen.getByText("max output tokens")).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "Continue Answer" }));
  expect(tauri.invoke).toHaveBeenCalledWith("technical_action", expect.objectContaining({
    action: { action: "continue", generationId: "g2" },
  }));
  emit(3, 0, { state: "answering", question: "A question", origin: "continue", continuedFrom: "g2" });
  expect(screen.getByText("Second visible prefix.")).toBeTruthy();
  emit(2, 3, { state: "delta", delta: " Stale suffix." });
  emit(3, 1, { state: "delta", delta: " Fresh continuation." });
  expect(screen.getByText("Second visible prefix. Fresh continuation.")).toBeTruthy();
  expect(screen.queryByText(/Stale suffix/)).toBeNull();
});

it("stores the configured provider key without passing a secret through IPC", async () => {
  const environmentCredential = { fromEnvironment: true, inWindows: false, windowsError: null };
  const configuration = {
    deepgramAvailable: true,
    openaiAvailable: true,
    deepgramCredential: environmentCredential,
    openaiCredential: environmentCredential,
  };
  tauri.listen.mockResolvedValue(() => undefined);
  tauri.invoke.mockImplementation(async name => {
    switch (name) {
      case "get_audio_devices": return [];
      case "load_settings": return defaultSettings;
      case "get_configuration_status": return configuration;
      case "store_provider_key":
        return { ...configuration, deepgramCredential: { ...environmentCredential, inWindows: true } };
      default: throw new Error("Unexpected command " + name);
    }
  });
  render(<App />);
  fireEvent.click(screen.getByRole("button", { name: "Open settings" }));
  fireEvent.click(await screen.findByRole("button", { name: "Save Deepgram key to Windows" }));
  await screen.findByRole("button", { name: "Remove Deepgram key from Windows" });
  expect(tauri.invoke).toHaveBeenCalledWith("store_provider_key", { provider: "deepgram" });
});

it("keeps knowledge sharing opt-in and rejects source events from superseded answers", async () => {
  const listeners = new Map<string, (event: { payload: unknown }) => void>();
  tauri.listen.mockImplementation(async (name, handler) => {
    listeners.set(name, handler);
    return () => listeners.delete(name);
  });
  let sessionId = "";
  const document = {
    id: 9, title: "Flux architecture", kind: "markdown", path: null, modifiedMs: null,
    contentHash: "synthetic", indexStatus: "indexed", chunkCount: 1, collectionIds: [1], embeddingModels: null,
  };
  let savedSelection = { collectionIds: [], shareContext: false, semantic: false, topK: 5, similarity: 0.32, budget: 2000 };
  tauri.invoke.mockImplementation(async (name, args) => {
    switch (name) {
      case "get_audio_devices": return [];
      case "load_settings": return defaultSettings;
      case "get_configuration_status": return { deepgramAvailable: false, openaiAvailable: true };
      case "clear_conversation": return { displayGeneration: 1 };
      case "technical_clock": return performance.now();
      case "technical_action": sessionId = args.sessionId; return;
      case "knowledge_library": return {
        collections: [{ id: 1, name: "Engineering" }], documents: [document], projects: [], facts: [],
        selection: savedSelection,
      };
      case "knowledge_select": savedSelection = args.selection; return;
      case "knowledge_document": return [{ heading: "Replication", locator: "Lines 1–2", body: "Fixture replication notes." }];
      default: throw new Error("Unexpected command " + name);
    }
  });
  const emit = (revision: number, sequence: number, update: object) => act(() =>
    listeners.get("technical-answer")?.({ payload: {
      sessionId, revision, sequence, displayGeneration: 1, questionId: "q" + revision, generationId: "g" + revision,
      emittedAtMs: performance.now(), ...update,
    } }));
  render(<App />);
  fireEvent.change(screen.getByLabelText("Session mode"), { target: { value: "technical" } });
  await screen.findByLabelText("Manual question");
  expect(tauri.invoke).not.toHaveBeenCalledWith("knowledge_select", expect.anything());
  fireEvent.click(screen.getByRole("button", { name: "Knowledge Base" }));
  const collection = await screen.findByRole("checkbox", { name: "Engineering" });
  const share = screen.getByRole("checkbox", { name: /Send matched excerpts/ }) as HTMLInputElement;
  expect(share.checked).toBe(false);
  fireEvent.click(collection);
  fireEvent.click(share);
  fireEvent.click(screen.getByRole("button", { name: "Save knowledge settings" }));
  await screen.findByText("Selection saved.");
  expect(tauri.invoke).toHaveBeenCalledWith("knowledge_select", expect.objectContaining({
    selection: expect.objectContaining({ collectionIds: [1], shareContext: true, semantic: false }),
  }));
  fireEvent.click(screen.getByRole("button", { name: "Back to call" }));
  fireEvent.change(screen.getByLabelText("Manual question"), { target: { value: "Explain my project architecture." } });
  fireEvent.click(screen.getByRole("button", { name: "Ask" }));
  emit(1, 0, { state: "answering", question: "Old question", origin: "manual" });
  emit(2, 0, { state: "answering", question: "Explain my project architecture.", origin: "manual" });
  emit(1, 1, { state: "sources", sources: [{ id: "S1", title: "Stale private source", locator: "Page 8" }] });
  emit(2, 1, { state: "sources", sources: [{ id: "S1", documentId: 9, title: document.title, locator: "Lines 1–2", kind: "markdown" }] });
  emit(2, 2, { state: "delta", delta: "The answer is still streaming." });
  expect(screen.getByText("The answer is still streaming.")).toBeTruthy();
  expect(screen.queryByText("Stale private source")).toBeNull();
  fireEvent.click(screen.getByText("Answer sources (1)"));
  fireEvent.click(screen.getByRole("button", { name: document.title }));
  await screen.findByText("Fixture replication notes.");
  expect(tauri.invoke).toHaveBeenCalledWith("knowledge_document", { documentId: 9, offset: 0 });

  cleanup();
  render(<App />);
  fireEvent.click(screen.getByRole("button", { name: "Knowledge Base" }));
  const reopened = await screen.findByRole("checkbox", { name: /Send matched excerpts/ }) as HTMLInputElement;
  await waitFor(() => expect(reopened.checked).toBe(true));
  fireEvent.change(screen.getByLabelText("Session mode"), { target: { value: "technical" } });
  expect(reopened.checked).toBe(true);
  expect(tauri.invoke).not.toHaveBeenCalledWith("knowledge_copy_selection", expect.anything());
});
