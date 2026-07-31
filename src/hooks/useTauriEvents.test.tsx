import { StrictMode, useCallback } from "react";
import { cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { useTauriEvents } from "./useTauriEvents";

const eventApi = vi.hoisted(() => ({ listen: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: eventApi.listen }));

function Probe() {
  const handler = useCallback((_payload: { value: string }) => undefined, []);
  useTauriEvents("test-event", handler);
  return null;
}

afterEach(() => {
  cleanup();
  eventApi.listen.mockReset();
});

describe("useTauriEvents", () => {
  it("unregisters every listener when StrictMode remounts and when unmounted", async () => {
    const firstUnlisten = vi.fn();
    const secondUnlisten = vi.fn();
    eventApi.listen
      .mockResolvedValueOnce(firstUnlisten)
      .mockResolvedValueOnce(secondUnlisten);

    const view = render(
      <StrictMode>
        <Probe />
      </StrictMode>,
    );

    await waitFor(() => expect(eventApi.listen).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(firstUnlisten).toHaveBeenCalledTimes(1));
    view.unmount();
    await waitFor(() => expect(secondUnlisten).toHaveBeenCalledTimes(1));
  });
});
