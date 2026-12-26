/**
 * What the Meeting page makes of Utter's answers: the meetings under their weeks and months,
 * when the next meeting is, a meeting's clock, who spoke how much, the transcript in turns. No
 * DOM, so it is tested.
 */
import type {
  CalendarEvent_Serialize as CalendarEvent,
  Calendar_Serialize as Calendar,
  LiveEvent_Serialize as LiveEvent,
  MeetingRow_Serialize as MeetingRow,
  Speaker,
  Task_Serialize as Task,
  TranscriptLine,
  WriteUp_Serialize as WriteUp,
} from "../bindings";

/** The meetings in the folder `folder`, or all of them for `null`. */
export function inFolder<T extends Pick<MeetingRow, "folder">>(meetings: T[], folder: string | null): T[] {
  return folder === null ? meetings : meetings.filter((meeting) => meeting.folder === folder);
}

/** How many levels each side's meter keeps. */
export const METER = 14;

/** A meeting followed as it records, then while it is written up. */
export interface Live {
  id: string;
  title: string;
  app: string | null;
  /** Seconds recorded when last told, and when that was. */
  seconds: number;
  toldAt: number;
  phase: "recording" | "stopped" | "transcribing" | "done" | "failed";
  failure: string | null;
  /** `name`: who the call window showed saying a far-side line, else none ("Them"). */
  lines: { you: boolean; at: number; text: string; name: string | null }[];
  saying: { you: string; them: string };
  warnings: string[];
  off: string | null;
  notes: { at: number | null; text: string }[];
  you: number[];
  them: number[];
}

/**
 * The live view after `event`, changed in place, or a new one for a meeting begun. A stream of
 * `meeting.live` opens with a `meeting` event and then sends all the app has kept, so that
 * event (`first`), or one for another meeting, starts the view afresh. The app sends the
 * `meeting` again every 5 s as a heartbeat; that one only brings the title, app and clock up to
 * date and keeps the lines, which are not sent again.
 */
export function applyLive(live: Live | null, event: LiveEvent, first: boolean, now: number = Date.now()): Live | null {
  if (event.event === "meeting") {
    if (live && !first && live.id === event.id) {
      live.title = event.title;
      live.app = event.app_name;
      live.seconds = event.seconds;
      live.toldAt = now;
      return live;
    }
    return {
      id: event.id,
      title: event.title,
      app: event.app_name,
      seconds: event.seconds,
      toldAt: now,
      phase: event.recording ? "recording" : "transcribing",
      failure: null,
      lines: [],
      saying: { you: "", them: "" },
      warnings: [],
      off: null,
      notes: [],
      you: [],
      them: [],
    };
  }
  if (!live) return null;
  switch (event.event) {
    case "line":
      live.lines.push({ you: event.side === "you", at: event.at, text: event.text, name: event.name ?? null });
      live.saying[event.side === "you" ? "you" : "them"] = "";
      break;
    case "saying":
      live.saying[event.side === "you" ? "you" : "them"] = event.text;
      break;
    case "warnings":
      live.warnings = event.texts;
      break;
    case "off":
      live.off = event.reason;
      break;
    case "note":
      live.notes.push({ at: event.at ?? null, text: event.text });
      break;
    case "levels":
      live.you = [...live.you, event.you].slice(-METER);
      live.them = [...live.them, event.them].slice(-METER);
      break;
    case "stopped":
      live.seconds = event.seconds;
      live.toldAt = now;
      live.phase = "stopped";
      live.saying = { you: "", them: "" };
      break;
    case "transcribing":
      live.phase = "transcribing";
      break;
    case "done":
      live.phase = "done";
      break;
    case "failed":
      live.phase = "failed";
      live.failure = event.reason;
      break;
  }
  return live;
}

/** The label of your side in a write-up. */
export const YOU = 0;

const MONTHS = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
export const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const DAY_MS = 86_400_000;

/** Local midnight of the day `ms` falls on. */
export function midnight(ms: number): number {
  const at = new Date(ms);
  return new Date(at.getFullYear(), at.getMonth(), at.getDate()).getTime();
}

/** The Monday that starts the week `ms` is in. */
export function weekStart(ms: number): number {
  const day = new Date(midnight(ms));
  const back = (day.getDay() + 6) % 7;
  day.setDate(day.getDate() - back);
  return day.getTime();
}

/** The heading a meeting started at `ms` goes under: This week, Last week (weeks start on
 * Monday), Earlier in this month, then its month. */
export function weekGroup(ms: number, now: number = Date.now()): string {
  const weeks = Math.round((weekStart(now) - weekStart(ms)) / (7 * DAY_MS));
  if (weeks <= 0) return "This week";
  if (weeks === 1) return "Last week";
  const [at, today] = [new Date(ms), new Date(now)];
  if (at.getMonth() === today.getMonth() && at.getFullYear() === today.getFullYear()) return `Earlier in ${MONTHS[at.getMonth()]}`;
  return `${MONTHS[at.getMonth()]} ${at.getFullYear()}`;
}

/** "10:30", the local time at `ms`. */
export function clockAt(ms: number): string {
  const at = new Date(ms);
  return `${String(at.getHours()).padStart(2, "0")}:${String(at.getMinutes()).padStart(2, "0")}`;
}

/** A meeting's day as the list says it: "27 Nov". */
export function dayMonth(ms: number): string {
  const at = new Date(ms);
  return `${at.getDate()} ${MONTHS[at.getMonth()].slice(0, 3)}`;
}

/** A meeting row's day: "Wed 10 Dec" under This week and Last week; "Tue 17" under a heading
 * that already says the month ("Earlier in November", "October 2026"). */
export function rowDay(ms: number, group: string): string {
  if (group === "This week" || group === "Last week") return dayShort(ms);
  const at = new Date(ms);
  return `${WEEKDAYS[at.getDay()]} ${at.getDate()}`;
}

/** A meeting row's second line on the right: when it started, the app (or By hand) and how long
 * it ran, "15:30 · Teams · 7 min". The app by name in text, so it reads the same on every
 * computer, with or without the app's icon. */
export function rowLine(meeting: Pick<MeetingRow, "startedMs" | "appName" | "source" | "durationSeconds">): string {
  // Meetings kept before the Mac's own calls were named "Phone call" say it the old way.
  const app = meeting.source === "manual" || !meeting.appName ? "By hand" : meeting.appName === "FaceTime or Phone" ? "Phone call" : meeting.appName;
  return [clockAt(meeting.startedMs), app, meeting.durationSeconds ? lengthSaid(meeting.durationSeconds) : null].filter(Boolean).join(" · ");
}

/** Whether `meeting` has every word of the list's filter in its title, gist or app, case
 * ignored; an empty filter keeps every meeting. */
export function matchesFilter(meeting: Pick<MeetingRow, "title" | "gist" | "appName">, filter: string): boolean {
  const said = [meeting.title, meeting.gist ?? "", meeting.appName ?? ""].join(" ").toLowerCase();
  return filter
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean)
    .every((word) => said.includes(word));
}

/** Seconds as a meeting's clock: `05:32`, or `1:05:32` past an hour. */
export function timestamp(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds));
  const h = Math.floor(whole / 3600);
  const m = Math.floor((whole % 3600) / 60);
  const s = whole % 60;
  const mm = String(m).padStart(2, "0");
  const ss = String(s).padStart(2, "0");
  return h > 0 ? `${h}:${mm}:${ss}` : `${mm}:${ss}`;
}

/** A turn's time as the write-up's transcript says it: "0:12", "12:40", "1:02:05". */
export function turnTime(seconds: number): string {
  return timestamp(seconds).replace(/^0(\d:)/, "$1");
}

/** A length, as every page says one: "21 s" under a minute, "44 min", "1 h 12 min" from an hour
 * (a meeting's, a dictation's, a period's meetings together). A clock ("0:12") is a time in a
 * recording, not a length. */
export function lengthSaid(seconds: number): string {
  if (seconds < 59.5) return `${Math.max(0, Math.round(seconds))} s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  return minutes % 60 === 0 ? `${minutes / 60} h` : `${Math.floor(minutes / 60)} h ${minutes % 60} min`;
}

/** A meeting's day as the write-up says it: "Tue 17 Nov". */
export function dayShort(ms: number): string {
  const at = new Date(ms);
  return `${WEEKDAYS[at.getDay()]} ${at.getDate()} ${MONTHS[at.getMonth()].slice(0, 3)}`;
}

/** A meeting's day as the day's note names it: "2026-11-17". */
export function dayKey(ms: number): string {
  const at = new Date(ms);
  return `${at.getFullYear()}-${String(at.getMonth() + 1).padStart(2, "0")}-${String(at.getDate()).padStart(2, "0")}`;
}

/** The summary as plain text to copy: the headline, each topic's title over its points, the
 * points under no topic as one paragraph, and the decisions. Empty with no summary. */
export function summaryText(summary: Pick<WriteUp, "headline" | "topics" | "points" | "decisions">): string {
  const blocks: string[] = [];
  if (summary.headline) blocks.push(summary.headline);
  for (const topic of summary.topics) blocks.push([topic.title, ...topic.points.map((point) => `- ${point}`)].join("\n"));
  const paragraph = summaryParagraph(summary.points);
  if (paragraph) blocks.push(paragraph);
  if (summary.decisions.length > 0) blocks.push(["Decisions", ...summary.decisions.map((decision) => `- ${decision}`)].join("\n"));
  return blocks.join("\n\n");
}

/** The summary's points as one paragraph, each ending in a full stop. */
export function summaryParagraph(points: string[]): string {
  return points
    .map((point) => point.trim())
    .filter(Boolean)
    .map((point) => (/[.!?…]$/.test(point) ? point : `${point}.`))
    .join(" ");
}

/** The calendar's meetings not over at `now`, soonest first. */
export function upcoming(calendar: Calendar | null, now: number = Date.now()): CalendarEvent[] {
  return (calendar?.events ?? []).filter((event) => event.end_ms > now).sort((a, b) => a.start_ms - b.start_ms);
}

/** How many calls the top of Meetings lists after the next one. */
const AFTER = 3;

/** What the top of the Meetings page says (`meetings-top.ts`). */
export type DayTop = {
  /** "3 calls today" and, when the calendar has one, "next at 10:30" ("next Tue 10:30" on
   * another day); or "Listening now" and the clock. */
  title: string;
  second: string | null;
  /** The next call, or the one recording: "Release check with Asha, on Zoom." */
  line: string | null;
  /** The calls after the next one, soonest first: the time, the title, and who and where, led by
   * the day when it is not today. */
  after: { time: string; title: string; line: string }[];
  /** The newest call written up with a gist. */
  last: { title: string; gist: string; when: string } | null;
  /** Today and the six days before it, oldest first; `null` with no call among them. `share` is a
   * day's time in calls beside the longest day's, `clock` the same as "1:11", empty for none. */
  week: { said: string; days: { name: string; clock: string; share: number; today: boolean }[] } | null;
};

/** The top of the Meetings page at `now`; `recording` is the call being recorded, `null` for none. */
export function dayTop(
  meetings: Pick<MeetingRow, "title" | "gist" | "status" | "startedMs" | "durationSeconds">[],
  calendar: Calendar | null,
  recording: { title: string; seconds: number } | null,
  now: number = Date.now(),
): DayTop {
  const today = dayKey(now);
  const day = (ms: number) => (dayKey(ms) === today ? null : WEEKDAYS[new Date(ms).getDay()]);
  const [next, ...rest] = upcoming(calendar, now).filter((event) => event.start_ms > now);
  const calls = meetings.filter((meeting) => dayKey(meeting.startedMs) === today).length;
  const nextDay = next ? day(next.start_ms) : null;
  const last = meetings.filter((meeting) => meeting.status === "done" && meeting.gist).sort((a, b) => b.startedMs - a.startedMs)[0];
  return {
    title: recording ? "Listening now" : calls === 0 ? "No calls today" : `${calls} ${calls === 1 ? "call" : "calls"} today`,
    second: recording ? timestamp(recording.seconds) : next ? `next ${nextDay ?? "at"} ${clockAt(next.start_ms)}` : null,
    line: recording ? orUntitled(recording.title) : next ? nextLine(next) : null,
    after: rest.slice(0, AFTER).map((event) => ({
      time: clockAt(event.start_ms),
      title: orUntitled(event.title),
      line: [day(event.start_ms), people(event.attendees), event.service].filter(Boolean).join(", "),
    })),
    last: last?.gist
      ? {
          title: orUntitled(last.title),
          gist: last.gist,
          when: [dayKey(last.startedMs) === today ? clockAt(last.startedMs) : dayMonth(last.startedMs), last.durationSeconds ? lengthSaid(last.durationSeconds) : null].filter(Boolean).join(", "),
        }
      : null,
    week: lastSevenDays(meetings, now),
  };
}

function nextLine(event: CalendarEvent): string {
  const who = people(event.attendees);
  return `${orUntitled(event.title)}${who ? ` with ${who}` : ""}${event.service ? `, on ${event.service}` : ""}.`;
}

/** Up to two names, then how many more: "Asha, Ravi and 3 more". */
function people(names: string[]): string {
  const more = names.length - 2;
  return names.slice(0, 2).join(", ") + (more > 0 ? ` and ${more} more` : "");
}

function lastSevenDays(meetings: Pick<MeetingRow, "startedMs" | "durationSeconds">[], now: number): DayTop["week"] {
  const days = Array.from({ length: 7 }, (_, index) => {
    const at = new Date(midnight(now));
    at.setDate(at.getDate() - 6 + index);
    const key = dayKey(at.getTime());
    const held = meetings.filter((meeting) => dayKey(meeting.startedMs) === key);
    return { name: WEEKDAYS[at.getDay()], today: index === 6, calls: held.length, seconds: held.reduce((sum, meeting) => sum + (meeting.durationSeconds ?? 0), 0) };
  });
  const calls = days.reduce((sum, day) => sum + day.calls, 0);
  const seconds = days.reduce((sum, day) => sum + day.seconds, 0);
  if (calls === 0 || seconds === 0) return null;
  const longest = Math.max(...days.map((day) => day.seconds));
  return {
    said: `${calls} ${calls === 1 ? "call" : "calls"}, ${lengthSaid(seconds)}`,
    days: days.map((day) => {
      const minutes = Math.max(1, Math.round(day.seconds / 60));
      return { name: day.name, today: day.today, share: day.seconds / longest, clock: day.seconds > 0 ? `${Math.floor(minutes / 60)}:${String(minutes % 60).padStart(2, "0")}` : "" };
    }),
  };
}

/** Each speaker's share of the talk, in whole percent, in the write-up's order. */
export function talkShare(speakers: Speaker[]): { speaker: Speaker; percent: number }[] {
  const total = speakers.reduce((sum, speaker) => sum + speaker.seconds, 0);
  return speakers.map((speaker) => ({ speaker, percent: total > 0 ? Math.round((speaker.seconds / total) * 100) : 0 }));
}

/** The transcript in turns: one speaker's lines in a row joined into one, at its first line's
 * time, a new turn starting `span` seconds in so a long stretch keeps its times. */
export function turns(said: TranscriptLine[], span = 30): TranscriptLine[] {
  const joined: TranscriptLine[] = [];
  for (const line of said) {
    const last = joined[joined.length - 1];
    if (last && last.label === line.label && line.at - last.at < span) last.text = `${last.text} ${line.text}`;
    else joined.push({ ...line });
  }
  return joined;
}

/** Which side of a meeting's recording is heard: both mixed, yours alone or theirs alone. */
export type Side = "both" | "you" | "them";

/** The side heard after `side`: both, then yours, then theirs, then both again. */
export function nextSide(side: Side): Side {
  return side === "both" ? "you" : side === "you" ? "them" : "both";
}

/** The index of the turn being said `seconds` into the meeting: the last to start by then, or
 * -1 before the first. `starts` are in order. */
export function turnAt(starts: number[], seconds: number): number {
  let found = -1;
  for (const [index, start] of starts.entries()) {
    if (start > seconds) break;
    found = index;
  }
  return found;
}

/** The tasks as text to copy: under each owner (You first, no one last, as "Unassigned"), with
 * the day each is due; yours each a box, ticked when done, anyone else's a plain bullet. */
export function tasksText(tasks: Task[]): string {
  const owners: (string | null)[] = [];
  for (const task of tasks) if (!owners.includes(task.owner)) owners.push(task.owner);
  const rank = (owner: string | null) => (owner === "You" ? 0 : owner === null ? 2 : 1);
  owners.sort((a, b) => rank(a) - rank(b));
  return owners
    .map((owner) => {
      const lines = tasks
        .filter((task) => task.owner === owner)
        .map((task) => `- ${isYours(task) ? `[${task.done ? "x" : " "}] ` : ""}${task.text}${task.due ? ` (due ${shownDue(task.due)})` : ""}`);
      return `${owner ?? "Unassigned"}:\n${lines.join("\n")}`;
    })
    .join("\n\n");
}

/** A due day (`YYYY-MM-DD`) as "Fri 16 Oct"; the text as it is when it is not one. */
export function shownDue(due: string): string {
  const match = /^(\d{4})-(\d{2})-(\d{2})$/.exec(due);
  if (!match) return due;
  const day = new Date(Number(match[1]), Number(match[2]) - 1, Number(match[3]));
  return `${WEEKDAYS[day.getDay()]} ${day.getDate()} ${MONTHS[day.getMonth()].slice(0, 3)}`;
}

/** Whether a task is yours, so ticked off; anyone else's, or no one's, is only listed. */
export function isYours(task: Task): boolean {
  return task.owner === "You";
}

/** A write-up's tasks split into yours and everyone else's, each in the summary's order, with
 * each one's place in the summary (what `meeting.tick` names). */
export function splitTasks(tasks: Task[]): { yours: { task: Task; index: number }[]; others: { task: Task; index: number }[] } {
  const placed = tasks.map((task, index) => ({ task, index }));
  return { yours: placed.filter(({ task }) => isYours(task)), others: placed.filter(({ task }) => !isYours(task)) };
}

/** "1 of 3 done", for your tasks in a write-up; `null` when none is yours. A tick saved on
 * someone else's task does not count. */
export function doneLine(tasks: Task[]): string | null {
  const yours = tasks.filter(isYours);
  return yours.length > 0 ? `${yours.filter((task) => task.done).length} of ${yours.length} done` : null;
}

/** A write-up's Transcribe Again: `null` when not offered (it was transcribed and summarised by
 * the model chosen), else why it is gray, empty when it can run. */
export function transcribeAgain(writeup: Pick<WriteUp, "failure" | "summary_failure" | "no_audio" | "stood_in">): string | null {
  if (!writeup.failure && !writeup.summary_failure && !writeup.stood_in) return null;
  return writeup.no_audio ?? "";
}

/** Why a meeting cannot be deleted now, as the menu says it; `null` when it can. */
export function busyWith(status: string, writing: boolean): string | null {
  if (status === "recording") return "Recording";
  if (status === "transcribing" || writing) return "Being written up";
  return null;
}

/** A meeting's title, or a word for one with none. */
export function orUntitled(title: string): string {
  return title.trim() || "Untitled meeting";
}

/** The note card's title for the day `key` (`YYYY-MM-DD`): "Today's note", else "Note · Wed 4 Nov". */
export function noteTitle(key: string, now: number = Date.now()): string {
  if (key === dayKey(now)) return "Today’s note";
  const [year, month, day] = key.split("-").map(Number);
  return `Note · ${dayShort(new Date(year, month - 1, day).getTime())}`;
}

/** What the note card says for a day with nothing written: "Nothing written today.", else
 * "Nothing written on Wed 4 Nov." */
export function noteEmpty(key: string, now: number = Date.now()): string {
  if (key === dayKey(now)) return "Nothing written today.";
  const [year, month, day] = key.split("-").map(Number);
  return `Nothing written on ${dayShort(new Date(year, month - 1, day).getTime())}.`;
}

/** A tab of a meeting's write-up. */
export type MeetingTab = "summary" | "transcript";

/** The write-up's tabs, which opens on the first. */
export const MEETING_TABS: MeetingTab[] = ["summary", "transcript"];
