import type { ConnectionStatus } from "../types";
export function StatusBar({ status, message }: { status: ConnectionStatus; message?: string }) { return <footer className={status === "error" ? "status-bar error" : "status-bar"}>{message || status.replaceAll("_", " ")}</footer>; }
