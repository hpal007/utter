/**
 * What Settings makes of Utter's answers: how many things to fix, the microphone's choices,
 * the speech model suggested, a download's progress. No DOM, so it is tested.
 */
import type {
  CalendarAccountState,
  Check_Serialize as Check,
  ConfigSet_Serialize as ConfigSet,
  Mic_Serialize as Mic,
  Model_Serialize as Model,
  ModelSuggestion,
  NewVersion,
  SettingChoices_Serialize as SettingChoices,
} from "../bindings";
import { shortModel } from "./dictations";

/** This computer as the window names it: "This Mac", or "This PC" on Windows. */
export const THIS_COMPUTER = typeof navigator !== "undefined" && navigator.userAgent.includes("Windows") ? "This PC" : "This Mac";

/** The key held with another for a shortcut, as its name runs into the other's: "⌘V", or "Ctrl+V". */
export const MOD = THIS_COMPUTER === "This PC" ? "Ctrl+" : "⌘";

/** Where a deleted meeting goes, by the name this computer gives it. */
export const TRASH_NAME = THIS_COMPUTER === "This PC" ? "Recycle Bin" : "Trash";

/** Where Claude Code's sign-in opens: Terminal on a Mac, a console window of its own on a PC. */
export const SIGN_IN_WINDOW = THIS_COMPUTER === "This PC" ? "the window that opened" : "Terminal";

/** The check the doctor gave by `name`. */
export function check(checks: Check[], name: string): Check | undefined {
  return checks.find((check) => check.name === name);
}

/** The settings `config.get` answers, by the key `utter config` takes. */
export function byKey(settings: ConfigSet[]): Map<string, unknown> {
  return new Map(settings.map((setting) => [setting.key, setting.value]));
}

/** A setting's value as text: a name or an id; empty for none or a value that is not text. */
export function text(value: unknown): string {
  return typeof value === "string" ? value : "";
}

/** A microphone in the list: what the page shows, and the value `microphone` takes for it. */
export interface Choice {
  shown: string;
  value: string;
}

/** The cleanup models on this computer, as the catalog names them. */
export function cleanupModels(models: Model[]): Model[] {
  return models.filter((model) => model.purpose === "cleanup" && model.installed);
}

/** The id of the cleanup model in use: the one the setting resolves to, or the setting as it is. */
export function cleanupModelInUse(models: Model[], value: string): string {
  return models.find((model) => model.chosen)?.id ?? value;
}

/** The cleanup model's choices: each one on this computer by its name, after the one in use when it
 * is not among them (not downloaded, or none), so the list always shows the one in use. The
 * window's Settings lists them so. */
export function cleanupModelChoices(models: Model[], now: string): Choice[] {
  const listed = models.map((model) => ({ shown: shortModel(model.label), value: model.id }));
  if (models.some((model) => model.id === now)) return listed;
  return [{ shown: now ? `${now} · not on this computer` : "None", value: now }, ...listed];
}

/**
 * The microphone's choices: the built-in one, the system default (`system`), then every
 * other microphone Utter lists, by name; one chosen but not connected stays, by the name Utter
 * last saw or its id, with the one used instead. While the system default is the
 * built-in one, the two are one choice: the system default when it is the one chosen, else the
 * built-in one.
 */
export function micChoices(mics: Mic[], value: string, system: string): Choice[] {
  const builtIn = mics.find((mic) => mic.built_in);
  const fallback = mics.find((mic) => mic.is_default);
  const first: Choice = {
    shown: builtIn
      ? `Built-in · ${builtIn.name}`
      : mics.length > 0
        ? "Built-in · none here, so the system default"
        : "Built-in",
    value: "",
  };
  const second: Choice = {
    shown: fallback ? `System default · ${fallback.name}` : "System default",
    value: system,
  };
  const same = builtIn !== undefined && fallback?.id === builtIn.id;
  const used = micInUse(mics);
  const choices: Choice[] = [
    ...(same ? [value === system ? second : first] : [first, second]),
    ...mics
      .filter((mic) => !mic.built_in)
      .map((mic) => ({
        shown: mic.connected === false ? notConnected(mic.name, used) : mic.name,
        value: mic.id,
      })),
  ];
  if (value && !choices.some((choice) => choice.value === value)) {
    choices.push({ shown: notConnected(value, used), value });
  }
  return choices;
}

/** The name of the microphone a dictation or a meeting opens now, when there is one. */
export function micInUse(mics: Mic[]): string | undefined {
  return mics.find((mic) => mic.chosen)?.name;
}

/** The label of a chosen microphone that is not connected, with the one used instead. */
function notConnected(name: string, used: string | undefined): string {
  return used ? `${name} · not connected, using ${used}` : `${name} · not connected`;
}

/** The chosen microphone when Utter lists it as not connected. */
export function micAway(mics: Mic[], value: string): Mic | undefined {
  return mics.find((mic) => mic.connected === false && mic.id === value);
}

/** The microphone's value as its choices have it: empty for none, and for the built-in one. */
export function micValue(value: unknown, mics: Mic[]): string {
  const id = text(value);
  return mics.some((mic) => mic.built_in && mic.id === id) ? "" : id;
}

/** The line under the speech model while none is chosen: the one that suits and why. */
export function suggestionLine(suggested: ModelSuggestion): string {
  return `Suggested: ${suggested.label} (${suggested.why}).`;
}

/** The line under the updates switch once a newer version is out; `null` while none is. */
export function updateLine(update: NewVersion | null): string | null {
  return update?.available ? `Utter ${update.available} is available. You have ${update.version}.` : null;
}

/** How much of a download is done, from 0 to 1. */
export function fraction(done: number | null, total: number | null): number {
  if (!done || !total || total <= 0) return 0;
  return Math.min(1, Math.max(0, done / total));
}

/** A row Settings shows: a setting by the key `utter config` takes, its name, and the
 * line under it when it has one. */
export interface SettingRow {
  key: string;
  label: string;
  sub?: string;
  /** Rarely changed: under Advanced at its section's end. */
  advanced?: true;
}

/** The row for the cloud provider's API key, kept in the OS key store and not in settings.toml. */
export const API_KEY = "\u0000api_key";

/** The row for starting Utter at login, which `login.set` changes and settings.toml does not hold. */
export const LOGIN = "\u0000login";
/** The rows for Claude Code and Claude Desktop, from `agents.list`. */
export const AGENTS = "\u0000agents";
/** The rows for Google Calendar and Outlook on Windows, from `calendar.accounts`. */
export const CALENDARS = "\u0000calendars";

/** A titled group of rows on a settings page, with its one-line purpose when its title alone
 * does not say it. */
export interface SettingGroup {
  title: string;
  purpose?: string;
  rows: SettingRow[];
}

/** The rows Settings shows, in groups, in order; the rest are in settings.toml.
 * Every row has a line under it, which a row with something live to say replaces. */
export const SETTING_GROUPS: SettingGroup[] = [
  {
    title: "Startup",
    rows: [{ key: LOGIN, label: "Start Utter at login", sub: "So dictation is ready whenever you are." }],
  },
  {
    title: "Updates",
    rows: [{ key: "check_for_updates", label: "Tell me about new versions", sub: "Asks GitHub once a day. Nothing you say or write is sent." }],
  },
  {
    title: "Storage",
    purpose: "What Utter keeps from your dictations and meetings, and for how long.",
    rows: [
      { key: "history_retention", label: "Keep dictations", sub: "How long dictations are kept." },
      { key: "delete_dictation_audio_after", label: "Delete dictation audio after", sub: "Deletes old dictation audio. The words stay." },
      { key: "delete_meeting_audio_after", label: "Delete meeting audio after", sub: "The transcript, summary, tasks and notes stay." },
    ],
  },
  {
    title: "Appearance",
    rows: [{ key: "appearance", label: "Theme", sub: "Light, dark, or as this computer is set." }],
  },
  {
    title: "Overlay",
    purpose: "The small black pill that shows while you dictate.",
    rows: [
      { key: "resting_pill", label: "Always on screen", sub: "Rests as a row of tiny U’s while nothing goes on. Off hides it until you dictate." },
      { key: "overlay_place", label: "Overlay position", sub: "Drag the overlay anywhere. Reset puts it back at the bottom centre." },
    ],
  },
  {
    title: "Speech",
    purpose: "Which model hears you, and in what language.",
    rows: [
      { key: "model", label: "Speech model", sub: "The model that turns your voice into text, on this computer." },
      { key: "language", label: "Language", sub: "What you speak. Auto is for Hindi and English mixed, with a model that reads both." },
      { key: "hindi_script", label: "Hindi words in", sub: "Roman letters, as Hinglish is typed, or the script they were heard in." },
    ],
  },
  {
    title: "Keys",
    purpose: "How you start and stop dictating, from any app.",
    rows: [
      { key: "shortcuts.hold", label: "Hold to dictate", sub: "Hold it, speak, let go. The text lands where your cursor is." },
      { key: "shortcuts.toggle", label: "Press to dictate", sub: "Press once to start and again to stop, for long dictations." },
      { key: "shortcuts.note", label: "Note pop-up key", sub: "Opens the day note from any app." },
      { key: "start_delay_ms", label: "Start delay", sub: "How long a shortcut waits before recording starts.", advanced: true },
      { key: "dictation_sounds", label: "Sounds", sub: "A short sound when Utter starts listening, and another when it stops." },
    ],
  },
  {
    title: "Microphone",
    rows: [
      { key: "microphone", label: "Microphone", sub: "Used for dictation and for your side of a meeting." },
      { key: "recording_limit_minutes", label: "Recording limit", sub: "A dictation stops and is typed out after this long.", advanced: true },
    ],
  },
  {
    title: "Writing",
    purpose: "What happens to your words before they are typed.",
    rows: [
      {
        key: "context_awareness",
        label: "Use text around the cursor",
        sub: "Helps cleanup match what you are writing. Read only while you dictate.",
      },
      { key: "press_enter_command", label: "Say “press enter” to send", sub: "Ending with “press enter” sends the message after typing it." },
    ],
  },
  {
    title: "Dictation cleanup",
    purpose: "Fixes punctuation and drops filler words before your text is typed.",
    rows: [
      { key: "cleanup", label: "Clean up punctuation and filler words", sub: "Off types your words exactly as heard." },
      { key: "cleanup_engine", label: "Runs on", sub: "On this computer, or a cloud model with your API key." },
      { key: "cleanup_model", label: "Cleanup model", sub: "The model on this computer that does the tidying." },
      { key: "cloud_provider", label: "Cloud provider", sub: "Who runs the cloud model." },
      { key: "cloud_base_url", label: "Address", sub: "Your provider's address, OpenAI-compatible or Anthropic's." },
      { key: "cloud_model", label: "Cloud model", sub: "The provider's model that cleans up your words." },
      { key: API_KEY, label: "API key" },
      { key: "context_model", label: "Context model", sub: "Tells cleanup which app you are in, from its name and window title.", advanced: true },
      { key: "cleanup_fallback", label: "If cleanup fails", sub: "Where it goes next. Off types your words as spoken.", advanced: true },
      {
        key: "instruction_guard",
        label: "Keep my words if the model answers them",
        sub: "When the model replies to what you said instead of tidying it, your words are typed as spoken.",
        advanced: true,
      },
    ],
  },
  {
    title: "Recording",
    purpose: "When Utter offers to record.",
    rows: [
      {
        key: "ask_to_record_calls",
        label: "Offer to record calls",
        sub: "A small prompt appears when a call starts in Meet, Teams, Zoom or WhatsApp.",
      },
    ],
  },
  {
    title: "Transcripts",
    purpose: "How a recorded call becomes text.",
    rows: [
      { key: "meeting_model", label: "Live transcript", sub: "The model that writes the call’s words as they are said, and tells who said what." },
      {
        key: "meeting_words_model",
        label: "Final transcript",
        sub: "Kept as heard live, or written again after the call. Qwen3-ASR is more accurate on Hindi and Hinglish.",
      },
    ],
  },
  {
    title: "Summaries and tasks",
    purpose: "Who writes each meeting’s summary and pulls out its tasks.",
    rows: [
      { key: "meeting_summary", label: "Summary model", sub: `Writes each meeting’s summary and its tasks. ${THIS_COMPUTER} runs Gemma\u00a04\u00a0E4B.` },
      { key: "claude_plan_model", label: "Claude plan model", sub: "The model Claude Code uses on your plan.", advanced: true },
    ],
  },
  {
    title: "AI apps",
    purpose: "Claude Code and Claude Desktop can read your meetings and words through Utter.",
    rows: [{ key: AGENTS, label: "Claude" }],
  },
  {
    title: "Calendars",
    purpose: "Your next meetings, for the tray, the Meetings page and meeting titles. Read only.",
    rows: [{ key: CALENDARS, label: "Google Calendar and Outlook" }],
  },
];

/** The settings that mean something only with cleanup on this computer, or only in the cloud,
 * and those that mean something wherever it runs. */
const LOCAL_ONLY = ["cleanup_model"];
const CLOUD_ONLY = ["cloud_provider", "cloud_base_url", "cloud_model", API_KEY, "context_model", "hindi_script"];
const CLEANUP_ONLY = ["cleanup_engine", "cleanup_fallback", "instruction_guard"];
/** The settings that mean something only for summaries on the Claude plan. */
const CLAUDE_ONLY = ["claude_plan_model"];
/** The settings that mean something only on a Mac: Qwen3-ASR's helper runs on macOS only. */
const MAC_ONLY = ["meeting_words_model"];
/** The rows only a PC shows: the Mac reads macOS Calendar, with nothing to sign in to. */
const PC_ONLY = [CALENDARS];

/** The groups as shown for these settings: the cloud's settings only while cleanup runs there,
 * the cleanup model only while it runs here, and none of cleanup's details while it is off. The
 * address only for a provider whose address is typed (`custom`), the context model only while
 * the text around the cursor is read, and the Claude plan's model only while it writes summaries. */
export function shownGroups(settings: Map<string, unknown>): SettingGroup[] {
  const on = settings.get("cleanup") === true;
  const cloud = text(settings.get("cleanup_engine")) === "cloud";
  const hidden = new Set([
    ...(cloud ? LOCAL_ONLY : CLOUD_ONLY),
    ...(on ? [] : [...CLEANUP_ONLY, ...LOCAL_ONLY, ...CLOUD_ONLY]),
    ...(text(settings.get("cloud_provider")) === "custom" ? [] : ["cloud_base_url"]),
    ...(settings.get("context_awareness") === true ? [] : ["context_model"]),
    ...(text(settings.get("meeting_summary")) === "claude-plan" ? [] : CLAUDE_ONLY),
    ...(THIS_COMPUTER === "This Mac" ? PC_ONLY : MAC_ONLY),
  ]);
  return SETTING_GROUPS.map((group) => ({
    ...group,
    rows: group.rows.filter((row) => !hidden.has(row.key)),
  })).filter((group) => group.rows.length > 0);
}

/** What a section's Advanced line says of the rows under it: how many are not as Utter sets them,
 * so one changed is never out of sight, else their names. */
export function advancedLine(rows: SettingRow[], settings: Map<string, unknown>, choices: Map<string, Pick<SettingChoices, "default">>): string {
  const changed = rows.filter((row) => {
    const rule = choices.get(row.key);
    return rule !== undefined && (settings.get(row.key) ?? "") !== (rule.default ?? "");
  }).length;
  return changed > 0 ? `${changed} changed` : rows.map((row) => row.label).join(", ");
}

/** Plain words for settings.toml's choices where they differ. */
const CHOICE_WORDS: Record<string, Record<string, string>> = {
  cleanup_engine: { local: THIS_COMPUTER, cloud: "API key" },
  appearance: { light: "Light", dark: "Dark", system: "System" },
  history_retention: { seven_days: "7 days", thirty_days: "30 days", ninety_days: "90 days", forever: "Forever" },
  delete_dictation_audio_after: { never: "Never", thirty_days: "30 days" },
  delete_meeting_audio_after: { never: "Never", thirty_days: "30 days" },
  language: { auto: "Auto", en: "English" },
  meeting_summary: { off: "Off", "gemma-4-e4b": THIS_COMPUTER, cloud: "API key", "claude-plan": "Claude plan" },
  meeting_words_model: { nemotron: "As heard live", "qwen3-asr-1.7b-8bit": "Qwen3-ASR (better Hindi)" },
  cleanup_fallback: { "": "Off", local: THIS_COMPUTER, cloud: "API key" },
  hindi_script: { roman: "Roman", original: "Original" },
  recording_limit_minutes: { "1": "1 minute", "2": "2 minutes", "5": "5 minutes", "10": "10 minutes" },
};

/** A choice as the list shows it: settings.toml's words in plain words where they differ. */
export function choiceLabel(key: string, value: string): string {
  return CHOICE_WORDS[key]?.[value] ?? value;
}

/** The start delay's choices: 0 to 500 ms in steps of 25, with one set off the steps kept. */
export function startDelayChoices(now: number): Choice[] {
  const steps = Array.from({ length: 21 }, (_, i) => i * 25);
  if (!steps.includes(now)) steps.push(now);
  return steps.sort((a, b) => a - b).map((ms) => ({ shown: ms === 0 ? "None" : `${ms / 1000} seconds`, value: String(ms) }));
}

/** A calendar account's row: the line under its name, its button (`connect`, `disconnect`,
 * `cancel` while the browser is waited on, or none) and whether it needs a look. */
export function calendarRow(state: CalendarAccountState, signingIn: boolean, provider: string): { detail: string; button: "connect" | "disconnect" | "cancel" | null; look: boolean } {
  if (signingIn) return { detail: "Waiting for you to sign in in your browser…", button: "cancel", look: false };
  switch (state) {
    case "connected":
      return { detail: "Connected.", button: "disconnect", look: false };
    case "expired":
      return { detail: "Sign-in expired: connect again.", button: "connect", look: true };
    case "not_set_up":
      return { detail: `Not set up in this build of Utter: it has no ${provider === "google" ? "Google" : "Microsoft"} client ID.`, button: null, look: false };
    case "not_connected":
      return {
        detail: provider === "microsoft" ? "Not connected. Work, school or personal Microsoft account." : "Not connected.",
        button: "connect",
        look: false,
      };
  }
}
