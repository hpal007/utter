/**
 * What the Dictation page makes of Utter's answers: the rows by day, how a dictation was made, which
 * row stays selected as new ones come in. No DOM, so it is tested.
 */
import type { DictationDetail_Serialize as DictationDetail, HistoryEntry_Serialize as HistoryEntry, ModelUsed_Serialize as ModelUsed } from "../bindings";
import { lengthSaid } from "./meetings";
import { MONTHS } from "./months";

/** The cleanup models' common start in the catalog's names, left out where it says nothing. */
const CLEANUP_NAME = "Utter dictation cleanup";

/** Today's and yesterday's dates on this computer, `2026-11-13`. */
export interface Days {
  today: string;
  yesterday: string;
}

/** The dates of `now` and the day before, on this computer's calendar. */
export function days(now: Date = new Date()): Days {
  const date = (at: Date) =>
    `${at.getFullYear()}-${String(at.getMonth() + 1).padStart(2, "0")}-${String(at.getDate()).padStart(2, "0")}`;
  const before = new Date(now);
  before.setDate(now.getDate() - 1);
  return { today: date(now), yesterday: date(before) };
}

/** A day as the list names it: Today, Yesterday, `2 Nov`, or `2 Nov 2025` from another year. */
export function dayName(date: string, known: Days): string {
  if (date === known.today) return "Today";
  if (date === known.yesterday) return "Yesterday";
  const [year, month, day] = date.split("-");
  const name = MONTHS[Number(month) - 1];
  if (!year || !name || !day) return date;
  const shown = `${Number(day)} ${name}`;
  return known.today.startsWith(year) ? shown : `${shown} ${year}`;
}

/** A dictation's date and time, from `recorded`. */
export function when(row: HistoryEntry): { date: string; time: string } {
  const [date = "", time = ""] = row.recorded.split(" ");
  return { date, time };
}

/** The rows under their days, newest first, as the list shows them. */
export function byDay(rows: HistoryEntry[], known: Days): { day: string; rows: HistoryEntry[] }[] {
  const groups: { date: string; day: string; rows: HistoryEntry[] }[] = [];
  for (const row of rows) {
    const { date } = when(row);
    const last = groups[groups.length - 1];
    if (last && last.date === date) last.rows.push(row);
    else groups.push({ date, day: dayName(date, known), rows: [row] });
  }
  return groups.map(({ day, rows }) => ({ day, rows }));
}

/** Words on one line. */
export function flat(words: string): string {
  return words.split(/\s+/).filter(Boolean).join(" ");
}

/** Milliseconds as seconds, `4.2 s`; empty for none. */
export function seconds(ms: number | null): string {
  return ms && ms > 0 ? `${(ms / 1000).toFixed(1)} s` : "";
}

/** How long it was spoken, `4 s spoken`, a length as every page says one; empty when unknown. */
export function spoken(row: HistoryEntry): string {
  return row.durationMs && row.durationMs > 0 ? `${lengthSaid(row.durationMs / 1000)} spoken` : "";
}

/** A model as the catalog names it, without the cleanup models' common start:
 * `Utter dictation cleanup LFM3 v4-rules (local)` is `LFM3 v4-rules (local)`. */
export function shortModel(name: string): string {
  if (!name.startsWith(CLEANUP_NAME)) return name;
  const rest = name.slice(CLEANUP_NAME.length).trim();
  if (!rest) return name;
  const inner = rest.startsWith("(") && rest.endsWith(")") ? rest.slice(1, -1) : null;
  return inner !== null && !inner.includes("(") ? inner : rest;
}

/** A model as the page names it: the cleanup models' common start and their `(local)` left out. */
function named(model: ModelUsed | null): string {
  return model ? shortModel(model.name).replace(/ \(local\)$/, "") : "";
}

/** How many things cleanup fixed: words taken out or put in side by side are one. */
export function fixes(changes: DictationDetail["changes"]): number {
  return changes.filter((run, i) => run.kind !== "equal" && (i === 0 || changes[i - 1].kind === "equal")).length;
}

/** The line under a dictation's words, which opens on what cleanup did; `shown` once it is read. */
export function foldLine(entry: HistoryEntry, shown: DictationDetail | null): string {
  // It failed before cleanup: only how it was heard is left to say.
  if (entry.failure && shown?.changes.length === 0) return "How it was heard";
  if (!entry.cleanupChanged) return "Cleanup changed nothing";
  if (entry.finalTextIsRaw) return "What cleanup suggested, not used";
  if (!shown) return "What cleanup fixed";
  const count = fixes(shown.changes);
  return `Cleanup fixed ${count} ${count === 1 ? "thing" : "things"}`;
}

/** How a dictation was made, in a sentence: "Heard by Nemotron, cleaned by Gemma, in 0.6 s."
 * What is not known is left out; that its audio was deleted is said after it. */
export function made(entry: HistoryEntry): string {
  const heard = named(entry.speechModel);
  const cleaned = named(entry.cleanupModel);
  const took = seconds(entry.totalMs);
  const parts = [heard && `heard by ${heard}`, cleaned && `cleaned by ${cleaned}`, took && (heard || cleaned ? `in ${took}` : `done in ${took}`)].filter(Boolean).join(", ");
  const sentence = parts && `${parts[0].toUpperCase()}${parts.slice(1)}.`;
  return [sentence, entry.noAudio && `${entry.noAudio}.`].filter(Boolean).join(" ");
}

/**
 * Which row is selected once the rows are asked for again: the newest stays on the newest, so a
 * dictation made since comes in selected; any other stays on the same dictation, or the same
 * place when it is gone.
 */
export function keepSelected(before: HistoryEntry[], at: number, after: HistoryEntry[]): number {
  if (after.length === 0) return -1;
  if (at <= 0) return 0;
  const id = before[at]?.id;
  const found = after.findIndex((row) => row.id === id);
  return found >= 0 ? found : Math.min(at, after.length - 1);
}

/** Whether two lists show the same: the same rows with the same words, marks and state. */
export function same(a: HistoryEntry[], b: HistoryEntry[]): boolean {
  return a.length === b.length && JSON.stringify(a) === JSON.stringify(b);
}
