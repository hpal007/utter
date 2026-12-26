/** Tests for what the Meeting page makes of Utter's answers (`meetings.ts`). */
import { describe, expect, it } from "vitest";
import type { CalendarEvent_Serialize as CalendarEvent, LiveEvent_Serialize as LiveEvent, Speaker } from "../bindings";
import {
  busyWith,
  transcribeAgain,
  shownDue,
  doneLine,
  splitTasks,
  tasksText,
  dayKey,
  dayTop,
  dayShort,
  lengthSaid,
  summaryParagraph,
  turnTime,
  applyLive,
  nextSide,
  talkShare,
  timestamp,
  turnAt,
  turns,
  upcoming,
  weekGroup,
  dayMonth,
  inFolder,
  matchesFilter,
  noteEmpty,
  noteTitle,
  rowDay,
  rowLine,
  type Live,
} from "./meetings";

/** Friday 13 November 2026, 10:18 here. */
const now = new Date(2026, 10, 13, 10, 18).getTime();
const at = (day: number, hour: number, minute = 0, month = 10) => new Date(2026, month, day, hour, minute).getTime();

const event = (start: number, minutes: number, more: Partial<CalendarEvent> = {}): CalendarEvent => ({
  id: "E",
  title: "Weekly product sync",
  start_ms: start,
  end_ms: start + minutes * 60_000,
  attendees: [],
  link: null,
  service: null,
  calendar: null,
  ...more,
});

const speaker = (label: number, name: string, seconds: number): Speaker => ({
  label,
  name,
  seconds,
});

describe("the meetings list", () => {
  it("puts meetings under this week, last week, then their month", () => {
    expect(weekGroup(at(10, 16), now)).toBe("This week");
    expect(weekGroup(at(9, 9), now)).toBe("This week");
    expect(weekGroup(at(8, 9), now)).toBe("Last week");
    expect(weekGroup(at(2, 9), now)).toBe("Last week");
    expect(weekGroup(at(1, 9), now)).toBe("Earlier in November");
    expect(weekGroup(at(24, 9, 0, 9), now)).toBe("October 2026");
  });

  it("says a meeting's day and month", () => {
    expect(dayMonth(at(4, 9))).toBe("4 Nov");
    expect(dayMonth(at(24, 9, 0, 9))).toBe("24 Oct");
  });

  it("says a row's day with its month only where the heading does not", () => {
    expect(rowDay(at(10, 9), "This week")).toBe("Tue 10 Nov");
    expect(rowDay(at(2, 9), "Last week")).toBe("Mon 2 Nov");
    expect(rowDay(at(1, 9), "Earlier in November")).toBe("Sun 1");
    expect(rowDay(at(24, 9, 0, 9), "October 2026")).toBe("Sat 24");
  });

  it("says a row's time, app and length, By hand for one started by hand", () => {
    const row = { startedMs: at(17, 15, 30), appName: "Teams", source: "auto", durationSeconds: 420 };
    expect(rowLine(row)).toBe("15:30 · Teams · 7 min");
    expect(rowLine({ ...row, source: "manual", durationSeconds: null })).toBe("15:30 · By hand");
  });

  it("filters rows on every word, in title, gist or app", () => {
    const row = { title: "Acme Bank: car insurance renewal", gist: "Send the renewal form", appName: "Teams" };
    expect(matchesFilter(row, "")).toBe(true);
    expect(matchesFilter(row, "acme teams")).toBe(true);
    expect(matchesFilter(row, "form")).toBe(true);
    expect(matchesFilter(row, "acme zoom")).toBe(false);
  });

  it("refuses to delete a meeting while it records or is written up", () => {
    expect(busyWith("recording", false)).toBe("Recording");
    expect(busyWith("transcribing", false)).toBe("Being written up");
    expect(busyWith("done", true)).toBe("Being written up");
    expect(busyWith("done", false)).toBeNull();
    expect(busyWith("failed", false)).toBeNull();
  });

  it("gives a meeting's clock, with hours past one", () => {
    expect(timestamp(332.4)).toBe("05:32");
    expect(timestamp(3932)).toBe("1:05:32");
    expect(timestamp(-1)).toBe("00:00");
  });
});

describe("the next meeting", () => {
  it("leaves out the meetings over, soonest first", () => {
    const over = event(at(13, 8), 30, { id: "over" });
    const later = event(at(13, 15), 30, { id: "later" });
    const sooner = event(at(13, 11), 30, { id: "sooner" });
    expect(upcoming({ access: "granted", events: [over, later, sooner] }, now).map((e) => e.id)).toEqual(["sooner", "later"]);
    expect(upcoming(null, now)).toEqual([]);
  });
});

describe("a write-up", () => {
  it("shares out the talk", () => {
    const speakers = [speaker(0, "You", 36), speaker(1, "Meera", 64)];
    expect(talkShare(speakers).map((share) => share.percent)).toEqual([36, 64]);
    expect(talkShare([speaker(0, "You", 0)])[0].percent).toBe(0);
  });

  it("joins one speaker's lines in a row into a turn", () => {
    const joined = turns([
      { at: 1, label: 1, text: "Aaj mausam kaisa hai" },
      { at: 4, label: 1, text: "Bolo." },
      { at: 9, label: 0, text: "Bas, kaam." },
    ]);
    expect(joined).toEqual([
      { at: 1, label: 1, text: "Aaj mausam kaisa hai Bolo." },
      { at: 9, label: 0, text: "Bas, kaam." },
    ]);
  });

  it("starts a new turn half a minute in, so a long stretch keeps its times", () => {
    const joined = turns([
      { at: 0, label: 1, text: "One." },
      { at: 20, label: 1, text: "Two." },
      { at: 35, label: 1, text: "Three." },
    ]);
    expect(joined.map((turn) => [turn.at, turn.text])).toEqual([
      [0, "One. Two."],
      [35, "Three."],
    ]);
  });

  it("copies the tasks by owner, You first, yours as boxes and others' as bullets", () => {
    const tasks = [
      { text: "Paint the fence", owner: "Meera", due: "2026-10-16", done: false },
      { text: "Pick the trip", owner: null, due: null, done: false },
      { text: "Book the room", owner: "You", due: null, done: true },
    ];
    expect(tasksText(tasks)).toBe("You:\n- [x] Book the room\n\nMeera:\n- Paint the fence (due Fri 16 Oct)\n\nUnassigned:\n- Pick the trip");
  });

  it("splits the tasks into yours and others', each in the summary's order with its place", () => {
    const tasks = [
      { text: "Paint the fence", owner: "Meera", due: null, done: false },
      { text: "Send the deck", owner: "You", due: null, done: false },
      { text: "Call the bank", owner: "Speaker 2", due: null, done: true },
      { text: "Pick the trip", owner: null, due: null, done: false },
      { text: "Book the room", owner: "You", due: null, done: true },
    ];
    const { yours, others } = splitTasks(tasks);
    expect(yours.map(({ task, index }) => [task.text, index])).toEqual([
      ["Send the deck", 1],
      ["Book the room", 4],
    ]);
    expect(others.map(({ task, index }) => [task.text, index])).toEqual([
      ["Paint the fence", 0],
      ["Call the bank", 2],
      ["Pick the trip", 3],
    ]);
    // Only yours count; a tick saved on Speaker 2's is ignored.
    expect(doneLine(tasks)).toBe("1 of 2 done");
    expect(doneLine(others.map(({ task }) => task))).toBeNull();
  });

  it("shows a due day short", () => {
    expect(shownDue("2026-11-06")).toBe("Fri 6 Nov");
    expect(shownDue("someday")).toBe("someday");
  });
});

describe("applyLive", () => {
  const meeting = (more: Partial<Extract<LiveEvent, { event: "meeting" }>> = {}): LiveEvent => ({
    event: "meeting",
    id: "M1",
    title: "Zoom call",
    app_name: "zoom.us",
    started: "2026-11-13T12:33:17Z",
    recording: true,
    seconds: 3,
    ...more,
  });
  const line = (text: string, side = "them"): LiveEvent => ({ event: "line", side, at: 1, text });
  /** The events of one `meeting.live` stream, applied in order to `live`. */
  const stream = (live: Live | null, events: LiveEvent[]) => events.reduce<Live | null>((v, e, i) => applyLive(v, e, i === 0, 1000), live);

  it("keeps the lines when the meeting is sent again as a heartbeat", () => {
    const live = stream(null, [meeting(), line("Hello."), line("Hi there.", "you"), meeting({ seconds: 8, title: "Weekly sync" }), line("Shall we start?")]);
    expect(live?.lines.map((l) => l.text)).toEqual(["Hello.", "Hi there.", "Shall we start?"]);
    expect(live?.title).toBe("Weekly sync");
    expect(live?.seconds).toBe(8);
    expect(live?.phase).toBe("recording");
  });

  it("keeps who the call window showed saying a far-side line", () => {
    const live = stream(null, [meeting(), { event: "line", side: "them", at: 2, text: "Morning.", name: "Dana Shah" }, line("Hi.")]);
    expect(live?.lines.map((l) => l.name)).toEqual(["Dana Shah", null]);
  });

  it("keeps the words being said across a heartbeat", () => {
    const live = stream(null, [meeting(), { event: "saying", side: "them", text: "so the plan" }, meeting({ seconds: 8 })]);
    expect(live?.saying.them).toBe("so the plan");
  });

  it("does not show a line twice when a new stream re-sends the meeting", () => {
    const first = stream(null, [meeting(), line("Hello.")]);
    const again = stream(first, [meeting({ seconds: 20 }), line("Hello."), line("Next.")]);
    expect(again?.lines.map((l) => l.text)).toEqual(["Hello.", "Next."]);
  });

  it("starts afresh for another meeting", () => {
    const first = stream(null, [meeting(), line("Hello.")]);
    const other = applyLive(first, meeting({ id: "M2" }), false, 1000);
    expect(other?.id).toBe("M2");
    expect(other?.lines).toEqual([]);
  });

  it("replaces the words being said with the line they end in", () => {
    const live = stream(null, [meeting(), { event: "saying", side: "you", text: "I think" }, line("I think so.", "you")]);
    expect(live?.saying.you).toBe("");
    expect(live?.lines.map((l) => l.text)).toEqual(["I think so."]);
  });

  it("stops with the clock where it ended and nothing being said", () => {
    const live = stream(null, [meeting(), { event: "saying", side: "them", text: "and then" }, { event: "stopped", seconds: 276 }]);
    expect(live?.phase).toBe("stopped");
    expect(live?.seconds).toBe(276);
    expect(live?.saying.them).toBe("");
  });

  it("ignores events before the meeting", () => {
    expect(applyLive(null, line("Hello."), true)).toBeNull();
  });
});

describe("playing a recording", () => {
  it("marks the last turn started by the time played", () => {
    const starts = [0.4, 12, 30.5];
    expect(turnAt(starts, 0)).toBe(-1);
    expect(turnAt(starts, 0.4)).toBe(0);
    expect(turnAt(starts, 29.9)).toBe(1);
    expect(turnAt(starts, 3600)).toBe(2);
    expect(turnAt([], 5)).toBe(-1);
  });

  it("goes through both sides, yours, then theirs", () => {
    expect(nextSide("both")).toBe("you");
    expect(nextSide("you")).toBe("them");
    expect(nextSide("them")).toBe("both");
  });
});

describe("Transcribe Again", () => {
  const none = { failure: null, summary_failure: null, no_audio: null, stood_in: null };
  it("is offered only when the transcript or summary was not made", () => {
    expect(transcribeAgain(none)).toBeNull();
    expect(transcribeAgain({ ...none, no_audio: "Audio deleted after 30 days" })).toBeNull();
    expect(transcribeAgain({ ...none, failure: "the disk is full" })).toBe("");
  });

  it("is offered when Gemma wrote the summary in Claude's place", () => {
    expect(transcribeAgain({ ...none, stood_in: { why: "Claude Code: Failed to authenticate", signed_out: true } })).toBe("");
  });

  it("is gray, saying why, once the audio is deleted", () => {
    expect(transcribeAgain({ ...none, summary_failure: "the model failed", no_audio: "Audio deleted after 30 days" })).toBe(
      "Audio deleted after 30 days",
    );
  });
});

describe("the write-up's header and transcript", () => {
  it("says a turn's time without a leading zero", () => {
    expect(turnTime(12)).toBe("0:12");
    expect(turnTime(760)).toBe("12:40");
    expect(turnTime(3725)).toBe("1:02:05");
  });

  it("says a meeting's length in minutes, or seconds under one", () => {
    expect(lengthSaid(2640)).toBe("44 min");
    expect(lengthSaid(118)).toBe("2 min");
    expect(lengthSaid(21)).toBe("21 s");
    expect(lengthSaid(4320)).toBe("1 h 12 min");
    expect(lengthSaid(3600)).toBe("1 h");
  });

  it("names the day short and as the note's key", () => {
    const ms = new Date(2026, 10, 17, 13, 32).getTime();
    expect(dayShort(ms)).toBe("Tue 17 Nov");
    expect(dayKey(ms)).toBe("2026-11-17");
  });

  it("joins the summary's points into one paragraph", () => {
    expect(summaryParagraph(["Meera wants a pilot", " Pricing comes later. ", ""])).toBe("Meera wants a pilot. Pricing comes later.");
  });
});

describe("the day's note", () => {
  it("names today's note, and another day's by its date", () => {
    expect(noteTitle("2026-11-13", now)).toBe("Today’s note");
    expect(noteEmpty("2026-11-13", now)).toBe("Nothing written today.");
    expect(noteEmpty("2026-11-04", now)).toBe("Nothing written on Wed 4 Nov.");
    expect(noteTitle("2026-11-04", now)).toBe("Note · Wed 4 Nov");
  });
});

describe("folders", () => {
  it("shows a folder's meetings alone", () => {
    const meetings = [
      { id: "a", startedMs: at(4, 12), folder: "f-bluefern" },
      { id: "b", startedMs: at(6, 12), folder: null },
      { id: "c", startedMs: at(9, 12), folder: "f-telaara" },
      { id: "d", startedMs: at(11, 12), folder: null },
    ];
    expect(inFolder(meetings, null).map((m) => m.id)).toEqual(["a", "b", "c", "d"]);
    const fern = inFolder(meetings, "f-bluefern");
    expect(fern.map((m) => m.id)).toEqual(["a"]);
  });
});

describe("the top of the Meetings page", () => {
  const call = (startedMs: number, minutes: number | null, more = {}) => ({ title: "Pricing", gist: "Ask for a new quote.", status: "done", startedMs, durationSeconds: minutes === null ? null : minutes * 60, ...more });
  const calendar = (...events: CalendarEvent[]) => ({ access: "granted" as const, events });

  it("counts today's calls and names the next one, past the one under way", () => {
    const top = dayTop([call(at(13, 9), 42), call(at(12, 9), 10)], calendar(event(at(13, 10), 60), event(at(13, 11, 30), 30, { title: "Release check", attendees: ["Asha"], service: "Zoom" })), null, now);
    expect([top.title, top.second, top.line]).toEqual(["1 call today", "next at 11:30", "Release check with Asha, on Zoom."]);
  });

  it("says a quiet day plainly, with nothing for what there is none of", () => {
    expect(dayTop([call(at(1, 9), 10, { gist: null })], null, null, now)).toEqual({ title: "No calls today", second: null, line: null, after: [], last: null, week: null });
    expect(dayTop([], calendar(event(at(17, 9), 30)), null, now).second).toBe("next Tue 09:00");
  });

  it("lists three calls after the next, the day said when it is not today", () => {
    const names = ["Asha", "Ravi", "Dev", "Meera"];
    const later = [11, 12, 15].map((hour) => event(at(13, hour), 30));
    const { after } = dayTop([], calendar(...later, event(at(14, 9), 30, { title: "Sync", attendees: names, service: "Zoom" }), event(at(15, 9), 30)), null, now);
    expect(after.map((next) => next.time)).toEqual(["12:00", "15:00", "09:00"]);
    expect(after[2]).toEqual({ time: "09:00", title: "Sync", line: "Sat, Asha, Ravi and 2 more, Zoom" });
  });

  it("shows the newest call written up, not one that failed or is still being written", () => {
    const rows = [call(at(13, 10), 5, { status: "failed" }), call(at(13, 9), 5, { status: "transcribing", gist: null }), call(at(12, 16), 71, { title: "Deliveries" })];
    expect(dayTop(rows, null, null, now).last).toEqual({ title: "Deliveries", gist: "Ask for a new quote.", when: "12 Nov, 1 h 11 min" });
  });

  it("adds up the last seven days, today last", () => {
    const week = dayTop([call(at(13, 9), 30), call(at(13, 8), 33), call(at(10, 9), 126), call(at(7, 0), null), call(at(6, 23), 60)], null, null, now).week;
    expect(week?.said).toBe("4 calls, 3 h 9 min");
    expect(week?.days.map((day) => [day.name, day.clock, day.share])).toEqual([["Sat", "", 0], ["Sun", "", 0], ["Mon", "", 0], ["Tue", "2:06", 1], ["Wed", "", 0], ["Thu", "", 0], ["Fri", "1:03", 0.5]]);
    expect(week?.days[6].today).toBe(true);
  });

  it("gives the heading to the call recording", () => {
    const top = dayTop([], calendar(event(at(13, 11), 30)), { title: " ", seconds: 754 }, now);
    expect([top.title, top.second, top.line]).toEqual(["Listening now", "12:34", "Untitled meeting"]);
  });
});
