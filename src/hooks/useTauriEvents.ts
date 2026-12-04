import { useEffect } from "react";
import { listen } from "@tauri-apps/api/event";

export function useTauriEvents<T>(name: string, handler: (payload: T) => void) {
  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;
    listen<T>(name, event => { if (active) handler(event.payload); }).then(value => {
      if (active) unlisten = value;
      else value();
    });
    return () => { active = false; unlisten?.(); };
  }, [name, handler]);
}
