import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { ConfigurationStatus } from "../types";

type Provider = "deepgram" | "openai";
type KeyAction = "store_provider_key" | "remove_provider_key";

export function CredentialSettings({ configuration, onChange }: {
  configuration?: ConfigurationStatus;
  onChange: (configuration: ConfigurationStatus) => void;
}) {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const changeKey = async (provider: Provider, action: KeyAction) => {
    if (action === "remove_provider_key" && !window.confirm("Remove this key from Windows Credential Manager?")) return;
    setPending(true);
    setError("");
    try {
      onChange(await invoke<ConfigurationStatus>(action, { provider }));
    } catch (error) {
      setError(String(error));
    } finally {
      setPending(false);
    }
  };

  return <section aria-label="Provider API keys">
    <h2 className="section-title">Provider API keys</h2>
    <p className="context-note">Save keys from your local environment in Windows Credential Manager. Local environment values take precedence.</p>
    {configuration && ([
      ["deepgram", "Deepgram", configuration.deepgramCredential],
      ["openai", "OpenAI", configuration.openaiCredential],
    ] as const).map(([provider, label, status]) => <div className="audio-source" key={provider}>
      <strong>{label}</strong>
      <p className="context-note">
        {status.fromEnvironment ? "Available from local environment" : status.inWindows ? "Available from Windows" : "Key missing"}
        {status.fromEnvironment && status.inWindows && " · Also stored in Windows"}
      </p>
      {status.windowsError && <p className="warning" role="alert">{status.windowsError}</p>}
      <div className="button-row">
        <button disabled={pending || !status.fromEnvironment} onClick={() => void changeKey(provider, "store_provider_key")}>Save {label} key to Windows</button>
        {status.inWindows && <button disabled={pending} onClick={() => void changeKey(provider, "remove_provider_key")}>Remove {label} key from Windows</button>}
      </div>
    </div>)}
    {error && <p className="warning" role="alert">{error}</p>}
  </section>;
}
