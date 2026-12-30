/**
 * The models under Settings → AI & Models, the parts that need no page: the models
 * `models.list` gives, by kind, which are in use and why that keeps them, and the disk they
 * take. Picking a model stays in Dictation, AI & Models' rows and Meetings; the tables download,
 * stop a download, edit and delete.
 */
import type { Model_Serialize as Model } from "../bindings";
import { THIS_COMPUTER } from "./choices";
import { MONTHS } from "./months";

/** A model as its table shows it: in use, and the line that says why it cannot be deleted. */
export interface ModelRow {
  model: Model;
  inUse: boolean;
  /** The job it does now, for its status: "Dictation", "Meetings", "Summaries"…; null when none. */
  job: string | null;
  /** Why Delete is off: it is in use, or it is a copy kept in another folder. */
  kept: string | null;
}

/** The kinds, in their order: each one's name, the line under it, and the purposes it holds. */
const GROUPS: { title: string; about: string; purposes: string[] }[] = [
  { title: "Speech", about: "Turns your voice into text, for dictation and meetings.", purposes: ["speech"] },
  { title: "Dictation cleanup", about: `Tidies dictation on ${THIS_COMPUTER.replace("This", "this")}. You can add your own.`, purposes: ["cleanup"] },
  { title: "Meeting words", about: "Writes each meeting’s words after the call, on this Mac.", purposes: ["meeting words"] },
  { title: "Meeting summary", about: `Writes summaries and tasks on ${THIS_COMPUTER.replace("This", "this")}.`, purposes: ["meeting summary"] },
  { title: "Meeting helpers", about: "Every meeting uses these.", purposes: ["speech detection", "speaker separation"] },
];

/** What each helper does, said before its own line. */
const HELPER_WORDS: Record<string, string> = {
  "speech detection": "Speech detection",
  "speaker separation": "Speaker separation",
};

/** The models in the section's groups, each with whether it is in use. `settings` is what
 * `config.get` answers, by key: the meeting speech model is `meeting_model`, which
 * `models.list` does not mark. */
export function modelGroups(models: Model[], settings: Map<string, unknown>): { title: string; about: string; rows: ModelRow[] }[] {
  return GROUPS.map((group) => ({
    title: group.title,
    about: group.about,
    rows: models.filter((model) => group.purposes.includes(model.purpose)).map((model) => modelRow(model, settings)),
  })).filter((group) => group.rows.length > 0);
}

function modelRow(model: Model, settings: Map<string, unknown>): ModelRow {
  const uses = usedFor(model, settings);
  const inUse = uses !== null;
  let kept: string | null = null;
  if (inUse && model.installed) kept = uses;
  else if (model.found_at) kept = "A copy in another Utter’s folder, used from there.";
  return { model, inUse, kept, job: inUse ? jobOf(model, settings) : null };
}

/** The job a model in use does, as its status names it. */
function jobOf(model: Model, settings: Map<string, unknown>): string {
  switch (model.purpose) {
    case "speech": {
      const meetings = settings.get("meeting_model") === model.id;
      if (model.chosen && meetings) return "Dictation and meetings";
      return model.chosen ? "Dictation" : "Meetings";
    }
    case "cleanup":
      return "Cleanup";
    case "meeting words":
      return "Meeting words";
    case "meeting summary":
      return model.chosen ? "Summaries" : "Summaries, as a backup";
    default:
      return "Meetings";
  }
}

/** Why a model in use cannot be deleted, or `null` when it is not in use. */
function usedFor(model: Model, settings: Map<string, unknown>): string | null {
  switch (model.purpose) {
    case "speech": {
      const dictation = model.chosen;
      const meetings = settings.get("meeting_model") === model.id;
      if (dictation && meetings) return "In use for dictation and meetings. Pick another speech model in Dictation and Meetings to delete it.";
      if (dictation) return "In use for dictation. Pick another speech model in Dictation to delete it.";
      if (meetings) return "In use for meetings. Pick another meeting speech model in Meetings to delete it.";
      return null;
    }
    case "cleanup":
      return model.chosen ? "In use for cleanup. Pick another cleanup model above to delete it." : null;
    case "meeting words":
      return model.chosen ? "In use for meeting words. Pick the meeting speech model in Transcripts to delete it." : null;
    case "meeting summary":
      if (model.chosen) return "In use for meeting summaries. Pick another summary model above to delete it.";
      // On the Claude plan it writes the summary when Claude cannot be reached.
      if (settings.get("meeting_summary") === "claude-plan") return "Writes summaries when Claude can’t be reached. Pick another summary model above to delete it.";
      return null;
    default:
      // The helpers: every meeting uses them.
      return "Meetings need it, so it can’t be deleted.";
  }
}

/** A model's status in its table: in use, on this computer, or not downloaded. */
export function modelStatus(row: ModelRow): string {
  if (row.model.update) return row.job ? `${row.job}, update ready` : "Update ready";
  if (row.inUse && row.model.installed) return row.job ?? "In use";
  // A copy kept in another Utter's folder can't be deleted from here, so the status says whose.
  if (row.model.installed && row.model.found_at) return "In another Utter";
  return row.model.installed ? `On ${THIS_COMPUTER.replace("This", "this")}` : "Not downloaded";
}

/** The first of a row's icon buttons: Stop while `pulling` (the model downloading, if any) is
 * this one, Download while it is not on this computer, Update while a newer one is out, else none. */
export function downloadAction(model: Model, pulling: string | null): "stop" | "download" | "update" | null {
  if (pulling === model.id) return "stop";
  if (model.update) return "update";
  return model.installed ? null : "download";
}

/** A model's line: a helper's starts with what it does. */
export function modelLine(model: Model): string {
  const words = HELPER_WORDS[model.purpose];
  const detail = withoutSize(model.detail);
  return words ? `${words}. ${detail}` : detail;
}

/** `models.list`'s lines end with the size ("… 475 MB.", "… 3.4 GB with its drafter."), which
 * the row shows in its own column. */
function withoutSize(detail: string): string {
  return detail.replace(/\s*\d+(\.\d+)?\s*(MB|GB)( with its drafter)?\.$/, "").trim();
}

/** The disk the models in the models folder take, in MB; copies used from elsewhere not counted. */
export function modelsOnDisk(models: Model[]): number {
  return models.filter((model) => model.installed && !model.found_at).reduce((sum, model) => sum + model.size_mb, 0);
}

/** A size as the section shows it: "475 MB", "1.4 GB", "2.3 MB". */
export function size(mb: number): string {
  if (mb >= 1000) return `${(mb / 1000).toFixed(1)} GB`;
  if (mb < 10) return `${mb.toFixed(1)} MB`;
  return `${Math.round(mb)} MB`;
}

/** What the delete dialog says under its question for a published model. */
export function deleteLine(model: Model): string {
  return `Its ${size(model.size_mb)} leave ${THIS_COMPUTER.replace("This", "this")}. You can download it again.`;
}

/** What the delete dialog says for a model the person added, which offers to keep its file. */
export function addedDeleteLine(model: Model): string {
  return `You added it, so it can’t be downloaded again. Delete its ${size(model.size_mb)} file too, or only take it out of Utter and keep the file.`;
}

/** The drafter file an edit leaves behind, to ask whether it goes too: the edited model's
 * drafter when Save takes it off or swaps it (`drafter` is the one kept or picked, `null` for
 * none), and no other model uses it. `null` when there is nothing to ask. */
export function drafterLeftBehind(editing: { drafter: string | null; drafter_shared: boolean }, drafter: string | null): string | null {
  // A file picked under the old one's name is brought in as that same file.
  if (!editing.drafter || editing.drafter_shared || drafter?.split(/[\\/]/).pop() === editing.drafter) return null;
  return editing.drafter;
}

/** What the dialog says under its question when Save leaves a drafter file behind. */
export function drafterLeftLine(file: string): string {
  return `${file} is no longer used. You added it, so it can’t be downloaded again. Delete the file too, or keep it in the models folder.`;
}

/** When the published list was last fetched, as the line under the heading says it:
 * "Model list checked 30 Nov 2026, 09:14", in this computer's time. */
export function fetchedLine(fetchedMs: number | null | undefined): string {
  if (fetchedMs == null) return "Model list not checked yet";
  const at = new Date(fetchedMs);
  const two = (n: number) => String(n).padStart(2, "0");
  return `Model list checked ${at.getDate()} ${MONTHS[at.getMonth()]} ${at.getFullYear()}, ${two(at.getHours())}:${two(at.getMinutes())}`;
}

/** A SHA-256 shortened for the sheet: "3f2a…c91e". */
export function shortHash(sha256: string): string {
  return `${sha256.slice(0, 4)}…${sha256.slice(-4)}`;
}

/** The Add and Edit sheet's fields, and what is known of the files picked. */
export interface SheetFields {
  name: string;
  runtime: string;
  prompt: string;
  /** Whether the model's file has been read (its hash known); always so when editing. */
  fileRead: boolean;
  /** The drafter picked or kept, `null` for none; `reading` while a picked one is read. */
  drafter: { reading: boolean } | null;
}

/** Why Add or Save cannot be pressed yet, or `null` when it can. Gemma needs its drafter. */
export function sheetWaitsFor(fields: SheetFields): string | null {
  if (!fields.fileRead || fields.drafter?.reading) return "Reading the file…";
  if (!fields.name.trim()) return "Give the model a name.";
  if (!fields.runtime) return "Pick its runtime.";
  if (!fields.prompt) return "Pick the prompt it was trained on.";
  if (fields.runtime === "gemma" && !fields.drafter) return "A Gemma model needs its drafter.";
  return null;
}
