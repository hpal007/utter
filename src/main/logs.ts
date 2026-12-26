/**
 * What the debug window makes of the app's log: each line read into its time, level, area and
 * fields, as `tracing-subscriber`'s `fmt` writes them (`<time>  <LEVEL> <target>: <message>
 * <key>=<value>…`), and the stats as rows, as `utter debug` prints them. No DOM, so it is tested.
 */
import type { InsightsInfo_Serialize as InsightsInfo } from "../bindings";

/** A log line's level. */
export type Level = "ERROR" | "WARN" | "INFO" | "DEBUG" | "TRACE";

/** What a line belongs to, by the code that wrote it. */
export type Group = "dictation" | "meeting" | "app";

/** One log line, read. */
export interface Entry {
  /** Milliseconds since 1970, when the line has a time. */
  ms: number | null;
  level: Level;
  /** The last useful part of the line's target (`dictation`, `context`, `recorder`). */
  area: string;
  group: Group;
  message: string;
  fields: [string, string][];
  /** Lines that followed it without a time of their own (a panic's message). */
  more: string[];
}

const LEVELS = new Set(["ERROR", "WARN", "INFO", "DEBUG", "TRACE"]);

const DICTATION_AREAS = new Set([
  "dictation",
  "clean_ahead",
  "cleanup",
  "context",
  "learning",
  "delivery",
  "hotkey",
  "secure_input",
  "audio",
  "pipeline",
  "pill",
  "session",
]);

/** A line as the log writes it, or `null` for any other line. */
export function parseLine(line: string): Entry | null {
  const match = /^(\S+)\s+(ERROR|WARN|INFO|DEBUG|TRACE) (.+?): (.*)$/.exec(line);
  if (!match) return null;
  const [, time, level, target, said] = match;
  const ms = Date.parse(time);
  if (Number.isNaN(ms) || !LEVELS.has(level)) return null;
  const { area, group } = areaOf(target);
  const { message, fields } = splitFields(said);
  return { ms, level: level as Level, area, group, message, fields, more: [] };
}

/** The lines read, a line without a time of its own kept with the one before it. */
export function readLines(lines: string[], into: Entry[] = []): Entry[] {
  for (const line of lines) {
    const entry = parseLine(line);
    const last = into[into.length - 1];
    if (entry) into.push(entry);
    else if (last) last.more.push(line);
    else into.push({ ms: null, level: "INFO", area: "", group: "app", message: line, fields: [], more: [] });
  }
  return into;
}

/** The area a target names, and its group: `utter_platform::context::macos` is `context`. */
export function areaOf(target: string): { area: string; group: Group } {
  const parts = target.split("::").filter((part) => !["macos", "windows", "linux", "mod"].includes(part));
  const area = parts.length === 0 || (parts.length === 1 && parts[0] === "utter_app") ? "app" : parts[parts.length - 1];
  const group: Group = target.includes("meeting") ? "meeting" : DICTATION_AREAS.has(area) ? "dictation" : "app";
  return { area, group };
}

/** `said` split at spaces outside double quotes. */
function words(said: string): string[] {
  const found: string[] = [];
  let word = "";
  let quoted = false;
  let escaped = false;
  for (const c of said) {
    if (escaped) {
      escaped = false;
      word += c;
    } else if (c === "\\" && quoted) {
      escaped = true;
      word += c;
    } else if (c === '"') {
      quoted = !quoted;
      word += c;
    } else if (c === " " && !quoted) {
      if (word) found.push(word);
      word = "";
    } else word += c;
  }
  if (word) found.push(word);
  return found;
}

/** The message and the `key=value` fields after it. A value runs on to the next `key=`, since
 * one written with `%` is not quoted; quotes around a value are taken off. */
export function splitFields(said: string): { message: string; fields: [string, string][] } {
  const message: string[] = [];
  const fields: [string, string][] = [];
  for (const word of words(said)) {
    const field = /^([A-Za-z_][A-Za-z0-9_.]*)=(.*)$/.exec(word);
    if (field) fields.push([field[1], field[2]]);
    else if (fields.length > 0) fields[fields.length - 1][1] += ` ${word}`;
    else message.push(word);
  }
  for (const field of fields) {
    let value = field[1];
    if (value.length >= 2 && value.startsWith('"') && value.endsWith('"')) value = value.slice(1, -1).replace(/\\"/g, '"');
    if (/^-?\d+\.\d{4,}$/.test(value)) value = Number(value).toFixed(3);
    field[1] = value;
  }
  return { message: message.join(" "), fields };
}

/** The gap since the line before, short: `+0.27s`, `+15.1s`, `+4m`, `+2h`. */
export function gap(ms: number): string {
  if (ms < 10_000) return `+${(ms / 1000).toFixed(2)}s`;
  if (ms < 60_000) return `+${(ms / 1000).toFixed(1)}s`;
  if (ms < 3_600_000) return `+${Math.round(ms / 60_000)}m`;
  return `+${Math.round(ms / 3_600_000)}h`;
}

/** A local time with milliseconds: `11:27:36.126`. */
export function clockMs(ms: number): string {
  const at = new Date(ms);
  const two = (n: number) => String(n).padStart(2, "0");
  return `${two(at.getHours())}:${two(at.getMinutes())}:${two(at.getSeconds())}.${String(at.getMilliseconds()).padStart(3, "0")}`;
}

/** The name of what a line starts, for the rule drawn over it. */
export function starts(entry: Entry): string | null {
  switch (entry.message) {
    case "dictation started":
      return "dictation";
    case "meeting recording started":
      return "meeting";
    case "Utter started":
      return "Utter started";
    default:
      return null;
  }
}

/** Whether a line has `needle` in its message, area, fields or the lines after it. */
export function contains(entry: Entry, needle: string): boolean {
  const lower = needle.toLowerCase();
  const has = (text: string) => text.toLowerCase().includes(lower);
  return has(entry.message) || has(entry.area) || entry.fields.some(([k, v]) => has(k) || has(v)) || entry.more.some(has);
}

/** The stats as label and words, as `utter debug` prints them. */
export function statsRows(info: Pick<InsightsInfo, "empty" | "today" | "week" | "allTime" | "timeSaved" | "streakDays" | "wordsPerMinute" | "localPercent" | "topApps" | "latency">): [string, string][] {
  if (info.empty) return [["", "No dictations yet."]];
  const rows: [string, string][] = [
    ["today", `${info.today.words} words in ${info.today.dictations} dictations`],
    ["this week", `${info.week.words} words in ${info.week.dictations} dictations`],
    ["all time", `${info.allTime.words} words in ${info.allTime.dictations} dictations`],
    ["time saved", info.timeSaved],
    ["streak", `${info.streakDays} days`],
  ];
  if (info.wordsPerMinute !== null) rows.push(["pace", `${info.wordsPerMinute} words a minute`]);
  rows.push(["on device", `${info.localPercent}% transcribed here`]);
  if (info.topApps.length > 0) rows.push(["apps", info.topApps.map((app) => `${app.name} ${app.percent}%`).join(", ")]);
  for (const stage of info.latency) {
    rows.push(["latency", `${stage.stage} p50 ${stage.p50Ms} ms, p90 ${stage.p90Ms} ms (${stage.samples} samples)`]);
  }
  return rows;
}
