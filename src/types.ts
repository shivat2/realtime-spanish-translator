export type ConnectionStatus = "idle" | "connecting" | "listening" | "speech_detected" | "processing" | "reconnecting" | "error";

export type AudioDevice = { id: string; name: string; isDefault: boolean };

export type AssistantResult = {
  sourceSpanish: string;
  englishTranslation: string;
  suggestedReplySpanish: string;
  suggestedReplyEnglish: string;
  needsUserInformation: boolean;
  questionForUser: string | null;
};

export type ConversationTurn = { id: string; speaker: "remote" | "user"; spanish: string; english?: string; createdAt: number };

export type UserSettings = {
  knownFacts: string;
  tone: "casual" | "neutral" | "professional";
  replyLength: "very_short" | "short" | "medium";
  spanishVariant: "neutral_latam" | "mexican" | "spain";
  endpointingMs: number;
  utteranceEndMs: number;
  alwaysOnTop: boolean;
};

export const defaultSettings: UserSettings = {
  knownFacts: "", tone: "neutral", replyLength: "short", spanishVariant: "neutral_latam",
  endpointingMs: 500, utteranceEndMs: 1000, alwaysOnTop: true
};
