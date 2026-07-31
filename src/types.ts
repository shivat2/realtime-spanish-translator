export type ConnectionStatus = "idle" | "connecting" | "listening" | "speech_detected" | "processing" | "reconnecting" | "error";

export type AudioDevice = { id: string; name: string; isDefault: boolean };

export type AssistantResult = {
  sourceSpanish: string;
  englishTranslation: string;
  suggestedReplySpanish: string;
  suggestedReplyEnglish: string;
  keyIdeas: string[];
  needsUserInformation: boolean;
  questionForUser: string | null;
};

export type AssistantProgress = {
  revision: number;
  displayGeneration: number;
  sourceSpanish: string;
  phase: "updating" | "translating" | "key_ideas" | "generating_reply";
  translation: string;
  keyIdeas: string[];
  suggestedReplySpanish: string;
  suggestedReplyEnglish: string;
};

export type AssistantResultEvent = { revision: number; displayGeneration: number; result: AssistantResult };
export type GenerationEvent = { displayGeneration: number };
export type TranscriptEvent = GenerationEvent & { text: string };
export type StatusEvent = GenerationEvent & { status: ConnectionStatus; message?: string };
export type AssistantErrorEvent = GenerationEvent & { revision?: number; message: string };

export type ConversationTurn = { id: string; speaker: "remote" | "user"; spanish: string; english?: string; createdAt: number };

export type UserSettings = {
  personalContext: PersonalContext;
  knownFacts: string;
  mode: "conversation" | "interview" | "long_form";
  tone: "casual" | "neutral" | "professional";
  replyLength: "brief" | "balanced" | "detailed";
  spanishVariant: "neutral_latam" | "mexican" | "spain";
  endpointingMs: number;
  utteranceEndMs: number;
  alwaysOnTop: boolean;
};
export type PersonalContext = { name: string; cityOrRegion: string; fieldOfStudy: string; jobOrCareerGoal: string; dietaryPreferences: string; hobbies: string; familyOrPets: string; exerciseHabits: string; travelExperiences: string; futureGoals: string; spanishLevel: string; otherFacts: string; freeForm: string };
export const emptyPersonalContext: PersonalContext = { name: "", cityOrRegion: "", fieldOfStudy: "", jobOrCareerGoal: "", dietaryPreferences: "", hobbies: "", familyOrPets: "", exerciseHabits: "", travelExperiences: "", futureGoals: "", spanishLevel: "", otherFacts: "", freeForm: "" };

export const defaultSettings: UserSettings = {
  personalContext: emptyPersonalContext, knownFacts: "", mode: "interview", tone: "neutral", replyLength: "balanced", spanishVariant: "neutral_latam",
  endpointingMs: 500, utteranceEndMs: 1000, alwaysOnTop: true
};
