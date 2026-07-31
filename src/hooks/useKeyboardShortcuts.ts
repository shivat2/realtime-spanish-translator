import { useEffect } from "react";

export function useKeyboardShortcuts(actions: { generate: () => void; copy: () => void; regenerate: () => void; dismiss: () => void }) {
  useEffect(() => { const onKey = (event: KeyboardEvent) => { if (event.key === "Escape") actions.dismiss(); if (event.ctrlKey && event.key === "Enter") { event.preventDefault(); actions.generate(); } if (event.ctrlKey && event.shiftKey && event.key.toLowerCase() === "c") { event.preventDefault(); actions.copy(); } if (event.ctrlKey && event.shiftKey && event.key.toLowerCase() === "r") { event.preventDefault(); actions.regenerate(); } }; window.addEventListener("keydown", onKey); return () => window.removeEventListener("keydown", onKey); }, [actions]);
}
