import type { ReactNode } from "react";
import type { PersonalContext, TechnicalSettings, UserSettings } from "../types";

const CONTEXT_LIMIT = 2500;
const fields: Array<[keyof PersonalContext, string, string]> = [
  ["name", "Name", ""], ["cityOrRegion", "City or region", ""], ["fieldOfStudy", "Field of study", ""], ["jobOrCareerGoal", "Job or career goal", ""], ["dietaryPreferences", "Dietary preferences", ""], ["hobbies", "Hobbies", ""], ["familyOrPets", "Family or pets", ""], ["exerciseHabits", "Exercise habits", ""], ["travelExperiences", "Travel experiences", ""], ["futureGoals", "Future goals", ""], ["otherFacts", "Other facts", ""]
];
export function SettingsPanel({ settings, onChange, onSave, onClose, onResetPersonalContext, children }: { settings: UserSettings; onChange: (value: UserSettings) => void; onSave: () => void; onClose: () => void; onResetPersonalContext: () => void; children?: ReactNode }) {
  const update = <K extends keyof UserSettings>(key: K, value: UserSettings[K]) => onChange({ ...settings, [key]: value });
  const updateTiming = (key: "endpointingMs" | "fallbackMs" | "continuationMs" | "pendingRetentionMs", value: string) =>
    update("technical", { ...settings.technical, [key]: Number(value) });
  const used = Object.values(settings.personalContext).join("").length;
  const updateContext = (key: keyof PersonalContext, value: string) => { const existing = settings.personalContext[key]; const nextLength = used - existing.length + value.length; if (nextLength <= CONTEXT_LIMIT) update("personalContext", { ...settings.personalContext, [key]: value }); };
  return <aside className="settings"><div className="panel-heading"><div className="section-title">Settings</div><button onClick={onClose}>×</button></div>
    <h2 className="section-title">Window</h2>
    <label className="toggle"><input type="checkbox" checked={settings.showInTaskbar} onChange={e => update("showInTaskbar", e.target.checked)} /> Show in taskbar</label>
    <label className="toggle"><input type="checkbox" checked={settings.minimizeToTray} onChange={e => update("minimizeToTray", e.target.checked)} /> Minimize to tray</label>
    <label className="toggle"><input type="checkbox" checked={settings.alwaysOnTop} onChange={e => update("alwaysOnTop", e.target.checked)} /> Always on top</label>
    <p className="context-note">With the taskbar button off, minimizing always uses the tray. Minimizing keeps capture running. Close or Quit stops capture.</p>
    {children}
    <h2 className="section-title">Technical audio timing</h2>
    <label>Technical speech endpoint (ms)<input type="number" min="100" max="3000" value={settings.technical.endpointingMs}
      onChange={event => updateTiming("endpointingMs", event.target.value)} /></label>
    <label>Technical fallback silence (ms)<input type="number" min="250" max="5000" value={settings.technical.fallbackMs}
      onChange={event => updateTiming("fallbackMs", event.target.value)} /></label>
    <label>Extend a committed question within (ms)<input type="number" min="500" max="15000" value={settings.technical.continuationMs}
      onChange={event => updateTiming("continuationMs", event.target.value)} /></label>
    <label>Keep an incomplete question for (ms)<input type="number" min="1000" max="60000" value={settings.technical.pendingRetentionMs}
      onChange={event => updateTiming("pendingRetentionMs", event.target.value)} /></label>
    <label>Technical answer depth
      <select value={settings.technical.answerDepth} onChange={event => update("technical", {
        ...settings.technical, answerDepth: event.target.value as TechnicalSettings["answerDepth"],
      })}>
        <option value="brief">Brief</option>
        <option value="balanced">Balanced</option>
        <option value="detailed">Detailed</option>
      </select>
    </label>
    <label>Mode<select value={settings.mode} onChange={e => update("mode", e.target.value as UserSettings["mode"])}><option value="conversation">Conversation</option><option value="interview">Interview</option><option value="long_form">Long-form</option></select></label>
    <label>Spanish level<select value={settings.personalContext.spanishLevel} onChange={e => updateContext("spanishLevel", e.target.value)}><option value="">Not specified</option><option value="first-semester">First semester</option><option value="third-semester">Third semester / intermediate</option><option value="advanced">Advanced</option></select></label>
    <label>Preferred answer length<select value={settings.replyLength} onChange={e => update("replyLength", e.target.value as UserSettings["replyLength"])}><option value="brief">Brief</option><option value="balanced">Balanced</option><option value="detailed">Detailed</option></select></label>
    <div className="context-heading"><div className="section-title">Personal context</div><span>{used}/{CONTEXT_LIMIT}</span></div>
    <p className="context-note">Optional. Only add facts the assistant may use; blank fields are never assumed.</p>
    <div className="context-grid">{fields.map(([key, label]) => <label key={key}>{label}<input value={settings.personalContext[key]} onChange={e => updateContext(key, e.target.value)} /></label>)}</div>
    <label>Additional context<textarea value={settings.personalContext.freeForm} maxLength={CONTEXT_LIMIT} onChange={e => updateContext("freeForm", e.target.value)} placeholder="Optional facts, preferences, or background…" /></label>
    <button className="danger" onClick={onResetPersonalContext}>Reset personal context</button>
    <label>Tone<select value={settings.tone} onChange={e => update("tone", e.target.value as UserSettings["tone"])}><option value="casual">Casual</option><option value="neutral">Neutral</option><option value="professional">Professional</option></select></label>
    <label>Spanish variant<select value={settings.spanishVariant} onChange={e => update("spanishVariant", e.target.value as UserSettings["spanishVariant"])}><option value="neutral_latam">Neutral Latin American</option><option value="mexican">Mexican</option><option value="spain">Spain</option></select></label>
    <label>Endpointing (ms)<input type="number" min="100" max="3000" value={settings.endpointingMs} onChange={e => update("endpointingMs", Number(e.target.value))} /></label><label>Utterance end (ms)<input type="number" min="500" max="5000" value={settings.utteranceEndMs} onChange={e => update("utteranceEndMs", Number(e.target.value))} /></label><button className="primary" onClick={onSave}>Save settings</button></aside>;
}
