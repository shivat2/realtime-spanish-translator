export type ConnectionStatus = "idle" | "connecting" | "listening" | "speech_detected" | "processing" | "reconnecting" | "error";

export type AudioDevice = { id: string; name: string; isDefault: boolean };
export type AudioSource = "system" | "microphone";
export type ListeningMode = "spanish" | "technical";
export type CredentialStatus = { fromEnvironment: boolean; inWindows: boolean; windowsError: string | null };
export type ConfigurationStatus = {
  deepgramAvailable: boolean;
  openaiAvailable: boolean;
  deepgramCredential: CredentialStatus;
  openaiCredential: CredentialStatus;
};
export type AudioEvent = { captureId: string; source: AudioSource };
export type AudioLevelEvent = AudioEvent & { level: number };
export type CaptureStateEvent = AudioEvent & (
  | { state: "capturing"; format: string }
  | { state: "error"; message: string }
  | { state: "stopped" }
);
export type AudioConnectionEvent = AudioEvent & { status: ConnectionStatus; message?: string | null };
export type AudioInputState = {
  status: "idle" | "starting" | CaptureStateEvent["state"];
  connection?: ConnectionStatus;
  level: number;
  format?: string;
  captureError?: string;
  connectionMessage?: string | null;
};
export type TranscriptLine = { text: string; source: AudioSource };
export type TechnicalTiming = {
  speechEndEstimateMs: number | null;
  audioTiming: {
    frameAgeMs: number;
    queueResidenceMs: number;
    resamplingMs: number;
    websocketSendMs: number;
    lastWordSendToFinalMs: number | null;
    deviceClock: boolean;
  } | null;
  finalTranscriptMs: number | null;
  transcriptBoundaryMs: number | null;
  candidateMs: number | null;
  committedMs: number | null;
  retrievalMs: number | null;
  promptStartedMs: number | null;
  promptReadyMs: number | null;
  requestStartedMs: number | null;
  firstProviderEventMs: number | null;
  firstTextDeltaMs: number | null;
  firstEmittedMs: number | null;
  firstUsefulEmittedMs: number | null;
  completedMs: number | null;
};
export type TechnicalTermination = {
  reason: string;
  usage: { inputTokens: number | null; outputTokens: number | null; reasoningTokens: number | null };
  httpStatus: number | null;
  incompleteReason: string | null;
  cancellationReason: string | null;
  attempts: number;
};
type AssemblyDiagnostic = {
  source: AudioSource | null;
  captureId: string | null;
  connectionId: string | null;
  utteranceIds: string[];
  segmentIds: string[];
  boundaries: string[];
  decision: string;
};
export type KnowledgeSource = {
  id: string;
  documentId: number | null;
  chunkId?: number | null;
  title: string;
  locator: string;
  kind: string;
};
export type TechnicalAnswerEvent = GenerationEvent & {
  sessionId: string;
  questionId: string;
  revision: number;
  generationId: string;
  sequence: number;
  emittedAtMs: number;
} & (
  | { state: "answering"; question: string; origin: string; assembly: AssemblyDiagnostic; continuedFrom: string | null }
  | { state: "sources"; sources: KnowledgeSource[] }
  | { state: "delta"; delta: string }
  | { state: "complete"; timing: TechnicalTiming; model: string; termination: TechnicalTermination }
  | { state: "error"; message: string; timing: TechnicalTiming; model: string; termination: TechnicalTermination; canContinue: boolean }
  | { state: "cancelled"; timing: TechnicalTiming; model: string; termination: TechnicalTermination }
);
export type QuestionSource = AudioSource | "both";
export type TechnicalSettings = {
  questionSource: QuestionSource;
  endpointingMs: number;
  fallbackMs: number;
  continuationMs: number;
  pendingRetentionMs: number;
  answerDepth: "brief" | "balanced" | "detailed";
};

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
export type TranscriptEvent = GenerationEvent & AudioEvent & { text: string; start: number; duration: number; segmentId?: string | null };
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
  showInTaskbar: boolean;
  minimizeToTray: boolean;
  technical: TechnicalSettings;
};
export type PersonalContext = { name: string; cityOrRegion: string; fieldOfStudy: string; jobOrCareerGoal: string; dietaryPreferences: string; hobbies: string; familyOrPets: string; exerciseHabits: string; travelExperiences: string; futureGoals: string; spanishLevel: string; otherFacts: string; freeForm: string };
export const emptyPersonalContext: PersonalContext = { name: "", cityOrRegion: "", fieldOfStudy: "", jobOrCareerGoal: "", dietaryPreferences: "", hobbies: "", familyOrPets: "", exerciseHabits: "", travelExperiences: "", futureGoals: "", spanishLevel: "", otherFacts: "", freeForm: "" };

export const defaultSettings: UserSettings = {
  personalContext: emptyPersonalContext, knownFacts: "", mode: "interview", tone: "neutral", replyLength: "balanced", spanishVariant: "neutral_latam",
  endpointingMs: 500, utteranceEndMs: 1000, alwaysOnTop: true,
  showInTaskbar: true, minimizeToTray: true,
  technical: { questionSource: "system", endpointingMs: 300, fallbackMs: 650, continuationMs: 4000, pendingRetentionMs: 15000, answerDepth: "balanced" },
};
