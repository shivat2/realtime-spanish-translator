import { useEffect } from "react";
import { listen } from "@tauri-apps/api/event";

export function useTauriEvents<T>(name: string, handler: (payload: T) => void) {
  useEffect(() => { let unlisten: (() => void) | undefined; listen<T>(name, event => handler(event.payload)).then(value => { unlisten = value; }); return () => unlisten?.(); }, [name, handler]);
}
