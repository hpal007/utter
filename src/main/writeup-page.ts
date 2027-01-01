/**
 * A finished call's page, in the live page's frame (live-page.ts): its name and length in a
 * heading, with Play and Copy summary; under it the summary, what the call came to first, or the
 * transcript; and beside that who spoke, the folder and the day's note over the notes written in
 * the call, on the paper they were written on. A call with no notes has no paper.
 */
import type { Note_Serialize as Note, Speaker, Task_Serialize as Task, WriteUp_Serialize as WriteUp } from "../bindings";
import { el, icon, type Child } from "./el";
import { setTip, tip, tipMore } from "./tip";
import {
  clockAt,
  dayShort,
  doneLine,
  lengthSaid,
  MEETING_TABS,
  orUntitled,
  shownDue,
  splitTasks,
  summaryParagraph,
  talkShare,
  transcribeAgain,
  turns,
  turnTime,
  YOU,
  type MeetingTab,
} from "./meetings";
import "./live-page.css";
import "./writeup-page.css";

const COPY = "M9 9h11v11H9zM5 15H4V4h11v1";
/** Three dots: the More menu. */
const MORE = "M5 12h.01M12 12h.01M19 12h.01";

/** The tick in a ticked task's box. */
const TICK = "M5 12l5 5 9-10";

/** What the page is made with: the tab open and whether the notes read in full, the parts the
 * Meeting page draws and keeps, and what each control does. */
export interface WriteupParts {
  tab: MeetingTab;
  /** Whether the notes are shown written out in full, where they were. */
  filled: boolean;
  /** Whether there is a recording to play from a turn. */
  playable: boolean;
  /** Play, and the strip it opens. */
  play: HTMLElement;
  player: HTMLElement;
  /** The folder's button, and its series tick. */
  folder: Child[];
  dayNote: HTMLElement;
  /** Who wrote the summary in Claude's place, if anyone did. */
  stoodIn: Child;
  said: Child;
  /** The summary as text to copy, empty when there is none. */
  summary: string;
  pickTab: (tab: MeetingTab) => void;
  swapNotes: () => void;
  copySummary: () => void;
  again: () => void;
  /** Whether a transcription asked for again is still running. */
  redoing: boolean;
  more: (event: MouseEvent, button: HTMLElement) => void;
  /** Ticks (`done`) or unticks the task at `index` of the write-up. */
  tick: (index: number, done: boolean) => void;
  name: (speaker: Speaker) => void;
  playFrom: (seconds: number) => void;
}

/** What scrolls on the page: the tab's own text and the notes, or in a narrow window all of it. */
const SCROLLERS = [".writeup-page", ".writeup-scroll", ".writeup-notes ul"];

/** Draws the page into `root`, with `sheet` over it. Drawn again in place (a step of its write-up
 * done, a name given), it stays where it was read. */
export function drawWriteupPage(root: HTMLElement, writeup: WriteUp, parts: WriteupParts, sheet: Child) {
  const read = SCROLLERS.map((part) => root.querySelector(part)?.scrollTop ?? 0);
  const page = el(
    "div",
    { class: "writeup-page" },
    heading(writeup, parts),
    el(
      "div",
      { class: "live-body" },
      el(
        "article",
        { class: "writeup-main" },
        tabBar(parts),
        parts.player,
        el(
          "div",
          { class: "writeup-scroll", role: "tabpanel", id: "meeting-panel", "aria-labelledby": `meeting-tab-${parts.tab}`, tabindex: "0" },
          parts.tab === "summary" ? summary(writeup, parts) : transcript(writeup, parts),
        ),
      ),
      el("aside", { class: "live-side" }, details(writeup, parts), parts.dayNote, writeup.notes.length > 0 ? notes(writeup.notes, parts) : null),
    ),
    parts.said,
  );
  root.replaceChildren(page, ...(sheet ? [sheet] : []));
  SCROLLERS.forEach((part, i) => {
    const scroller = root.querySelector(part);
    if (scroller) scroller.scrollTop = read[i];
  });
}

/** The part of the page the keys scroll: the tab's text, or the whole page in a narrow window. */
export function writeupScroller(root: HTMLElement): Element | null {
  const text = root.querySelector(".writeup-scroll");
  return text && getComputedStyle(text).overflowY === "visible" ? root.querySelector(".writeup-page") : text;
}

/** Marks the transcript's turn at `index`, the one being heard; -1 marks none. */
export function markHeard(rows: HTMLElement[], index: number) {
  rows.forEach((row, at) => row.classList.toggle("playing", at === index));
}

/** The transcript's rows on the page, in order; each one's time is its `data-at`. */
export function turnRows(root: HTMLElement): HTMLElement[] {
  return [...root.querySelectorAll<HTMLElement>(".writeup-turns .live-turn[data-at]")];
}

/** The lines under a finished call's name: when it was and on what app, then what is still being
 * done or went wrong, if anything. */
export function headLines(writeup: Pick<WriteUp, "started_ms" | "duration_seconds" | "app_name" | "status" | "writing" | "failure" | "no_audio" | "summary_failure">): { when: string; doing: string | null; problems: string[]; aside: string | null } {
  const start = clockAt(writeup.started_ms);
  const span = writeup.duration_seconds ? `${start}–${clockAt(writeup.started_ms + writeup.duration_seconds * 1000)}` : start;
  const failed = writeup.status === "failed";
  return {
    when: `${dayShort(writeup.started_ms)}, ${span}${writeup.app_name ? `, on ${writeup.app_name}` : ""}`,
    doing: writeup.writing ?? (failed || writeup.status === "done" ? null : "Transcribing"),
    problems: [
      writeup.failure ? `Not transcribed: ${writeup.failure}` : failed ? "Not transcribed" : null,
      writeup.summary_failure ? `A new summary was not written: ${writeup.summary_failure}` : null,
    ].filter((line) => line !== null),
    aside: writeup.no_audio,
  };
}

function heading(writeup: WriteUp, parts: WriteupParts): HTMLElement {
  const title = orUntitled(writeup.title);
  const { when, doing, problems, aside } = headLines(writeup);
  // Delete is kept in a ⋯ menu, off the row of buttons, so it does not look like Play.
  const more = el("button", { type: "button", class: "btn square", "aria-label": "More", ...tip("More"), "aria-haspopup": "menu" }, icon([MORE]));
  more.addEventListener("click", (event) => parts.more(event, more));
  const copy = el("button", { type: "button", class: "btn main" }, icon([COPY]), "Copy summary");
  copy.addEventListener("click", parts.copySummary);
  return el(
    "header",
    { class: "live-head" },
    el(
      "div",
      { class: "live-say" },
      el(
        "h2",
        { class: "day-title" },
        el("span", { class: "live-title", ...tip(title) }, title),
        " ",
        writeup.duration_seconds ? el("span", { class: "day-second live-clock" }, lengthSaid(writeup.duration_seconds)) : null,
      ),
      el("p", { class: "live-state" }, when),
      doing ? el("p", { class: "writeup-line" }, doing) : null,
      ...problems.map((line) => el("p", { class: "writeup-line problem" }, line)),
      aside ? el("p", { class: "writeup-line" }, aside) : null,
      parts.stoodIn,
    ),
    el("div", { class: "writeup-acts" }, more, again(writeup, parts), parts.play, parts.summary ? copy : null),
  );
}

/** Transcribe again: only when there is something to do again, gray with why when it cannot. */
function again(writeup: WriteUp, parts: WriteupParts): Child {
  const why = transcribeAgain(writeup);
  if (why === null) return null;
  const made = el("button", { type: "button", class: "btn", disabled: !!why || parts.redoing }, "Transcribe again");
  if (why) setTip(made, why);
  made.addEventListener("click", parts.again);
  return made;
}

/** The tabs as plain words, the open one underlined. */
function tabBar({ tab: open, pickTab }: WriteupParts): HTMLElement {
  const names: Record<MeetingTab, string> = { summary: "Summary", transcript: "Transcript" };
  // The tab pattern: one stop for the row, ← → (and Home, End) move between the tabs.
  return el(
    "div",
    { class: "meeting-tabs", role: "tablist", "aria-label": "The meeting" },
    ...MEETING_TABS.map((tab, index) => {
      const on = tab === open;
      const button = el(
        "button",
        { type: "button", role: "tab", id: `meeting-tab-${tab}`, "aria-controls": "meeting-panel", "aria-selected": on ? "true" : "false", tabindex: on ? "0" : "-1" },
        names[tab],
      );
      button.addEventListener("click", () => pickTab(tab));
      button.addEventListener("keydown", (event) => {
        const last = MEETING_TABS.length - 1;
        const to =
          event.key === "ArrowRight" ? MEETING_TABS[index === last ? 0 : index + 1]
          : event.key === "ArrowLeft" ? MEETING_TABS[index === 0 ? last : index - 1]
          : event.key === "Home" ? MEETING_TABS[0]
          : event.key === "End" ? MEETING_TABS[last]
          : null;
        if (!to) return;
        event.preventDefault();
        event.stopPropagation();
        pickTab(to);
        document.getElementById(`meeting-tab-${to}`)?.focus();
      });
      return button;
    }),
  );
}

/** Whether the call is still being transcribed or its summary written. */
function notYet(writeup: Pick<WriteUp, "status" | "writing">): boolean {
  return !!writeup.writing || (writeup.status !== "done" && writeup.status !== "failed");
}

/** What the call came to and what was decided, then each topic, then the tasks. */
function summary(writeup: WriteUp, parts: WriteupParts): HTMLElement {
  const list = (items: string[]) => el("ul", {}, ...items.map((item) => el("li", {}, item)));
  const part = (name: string, body: HTMLElement) => el("section", {}, el("h3", {}, name), body);
  const paragraph = summaryParagraph(writeup.points);
  const written = !!writeup.headline || writeup.topics.length > 0 || writeup.decisions.length > 0 || !!paragraph;
  return el(
    "div",
    { class: "writeup-summary" },
    written ? null : el("p", { class: "dim" }, notYet(writeup) ? "The summary shows here once it is written." : (writeup.no_summary ?? "No summary was written for this meeting.")),
    writeup.headline ? el("p", { class: "writeup-outcome" }, writeup.headline) : null,
    writeup.decisions.length > 0 ? part("Decided", list(writeup.decisions)) : null,
    ...writeup.topics.map((topic) => part(topic.title, list(topic.points))),
    paragraph ? el("p", {}, paragraph) : null,
    written || writeup.tasks.length > 0 ? tasks(writeup.tasks, parts) : null,
  );
}

/** The tasks: yours first, each a row to tick; then everyone else's as plain bullets. */
function tasks(all: Task[], { tick }: WriteupParts): HTMLElement {
  const { yours, others } = splitTasks(all);
  const done = doneLine(all);
  return el(
    "section",
    { class: "tasks" },
    el("div", { class: "tasks-head" }, el("h3", {}, "Tasks"), el("span", { class: "tasks-done" }, done)),
    all.length > 0 ? null : el("p", { class: "dim" }, "No tasks came out of this meeting."),
    ...yours.map(({ task, index }) => {
      const row = el(
        "button",
        { type: "button", class: task.done ? "task done" : "task", role: "checkbox", "aria-checked": task.done ? "true" : "false", "data-task": String(index) },
        el("span", { class: "task-box", "aria-hidden": "true" }, icon([TICK])),
        el("span", { class: "task-text" }, task.text),
        taskWho(task),
      );
      row.addEventListener("click", () => tick(index, !task.done));
      return row;
    }),
    others.length > 0 && yours.length > 0 ? el("div", { class: "tasks-theirs" }, "Theirs") : null,
    ...others.map(({ task }) =>
      el("div", { class: "task other" }, el("span", { class: "task-bullet", "aria-hidden": "true" }), el("span", { class: "task-text" }, task.text), taskWho(task)),
    ),
  );
}

/** Shows the task at `index` of the write-up on the page as it now is, in place, so its tick is
 * drawn or taken off rather than the page drawn anew. */
export function markTask(root: HTMLElement, all: Task[], index: number) {
  const row = root.querySelector(`.task[data-task="${index}"]`);
  row?.classList.toggle("done", all[index].done);
  row?.setAttribute("aria-checked", all[index].done ? "true" : "false");
  const count = root.querySelector(".tasks-done");
  if (count) count.textContent = doneLine(all);
}

/** A task's gray end text: who does it and the day it is due, if either is known. */
function taskWho(task: Task): HTMLElement | null {
  const who = [task.owner, task.due ? shownDue(task.due) : null].filter(Boolean).join(" · ");
  return who ? el("span", { class: "task-who" }, who) : null;
}

/** Whether a far-side speaker can be named now: once the call is written up. */
function nameable(writeup: WriteUp): boolean {
  return writeup.status === "done" && !writeup.writing;
}

/** Why there is no transcript: it is still being written, it failed, or no one spoke. */
export function noTranscript(writeup: Pick<WriteUp, "status" | "writing">): string {
  if (writeup.status === "failed") return "This call was not transcribed.";
  return notYet(writeup) ? "The transcript shows here once it is written." : "Nothing was said.";
}

/** What was said, a speaker named once for the turns they say one after another. */
function transcript(writeup: WriteUp, parts: WriteupParts): HTMLElement {
  const said = writeup.said.length > 0 ? turns(writeup.said) : writeup.live.map((line) => ({ at: line.at, label: line.you ? YOU : 1, text: line.text }));
  if (said.length === 0) return el("p", { class: "dim" }, noTranscript(writeup));
  return el(
    "div",
    { class: "writeup-turns" },
    ...said.map((line, i) => {
      const speaker = writeup.speakers.find((found) => found.label === line.label);
      const name = speaker?.name ?? (line.label === YOU ? "You" : `Speaker ${line.label}`);
      const same = said[i - 1]?.label === line.label;
      const who = el("button", { type: "button", class: "who", ...tip(name), disabled: !speaker || line.label === YOU || !nameable(writeup) }, name);
      if (speaker) who.addEventListener("click", () => parts.name(speaker));
      const clock = turnTime(line.at);
      const time = parts.playable
        ? el("button", { type: "button", class: "at play-from", ...tip(`Play from ${clock}`), "aria-label": `Play from ${clock}` }, clock)
        : el("span", { class: "at" }, clock);
      if (parts.playable) time.addEventListener("click", () => parts.playFrom(line.at));
      return el("div", { class: same ? "live-turn same" : "live-turn", "data-at": String(line.at) }, same ? el("span", { class: "who" }) : who, el("p", {}, line.text), time);
    }),
  );
}

/** Who spoke and how much, who was invited and did not, and the folder. */
function details(writeup: WriteUp, parts: WriteupParts): HTMLElement {
  const shares = talkShare(writeup.speakers);
  const others = ["them", "s2", "s3", "s4", "s5"];
  const colourOf = (label: number) => (label === YOU ? "you" : others[(writeup.speakers.findIndex((s) => s.label === label) - 1 + others.length) % others.length]);
  const chips = shares.map(({ speaker, percent }) => {
    const you = speaker.label === YOU;
    const open = !you && nameable(writeup);
    const chip = el(
      "button",
      { type: "button", class: `chip-speaker ${colourOf(speaker.label)}`, disabled: !open, ...tipMore(you ? "You" : open ? "Name them" : "Named once it is written up") },
      el("i", { "aria-hidden": "true" }),
      `${speaker.name} ${percent}%`,
      // An unnamed speaker says it can be named, not only on hover.
      open && /^Speaker \d+$/.test(speaker.name) ? el("span", { class: "chip-name" }, "Name") : null,
    );
    chip.addEventListener("click", () => parts.name(speaker));
    return chip;
  });
  const bar = el(
    "div",
    { class: "share-bar", role: "img", "aria-label": shares.map(({ speaker, percent }) => `${speaker.name} ${percent} percent`).join(", ") },
    ...shares.map(({ speaker, percent }) => {
      const part = el("i", { class: colourOf(speaker.label) });
      part.style.width = `${percent}%`;
      return part;
    }),
  );
  // People invited who are not among the speakers: the speakers are named under Speakers.
  const spoke = new Set(writeup.speakers.map((speaker) => speaker.name.toLowerCase()));
  const people = writeup.invited.filter(
    (name, index, all) => !spoke.has(name.toLowerCase()) && all.findIndex((other) => other.toLowerCase() === name.toLowerCase()) === index,
  );
  /** One fact: its name, then what it is. */
  const fact = (name: string, ...value: Child[]) => el("div", { class: "fact" }, el("span", { class: "fact-name" }, name), el("span", { class: "fact-value" }, ...value));
  return el(
    "section",
    { class: "details", "aria-label": "About the meeting" },
    shares.length > 0 ? fact("Speakers", el("span", { class: "share" }, ...chips), bar) : null,
    people.length > 0 ? fact("Invited", people.join(", ")) : null,
    fact("Folder", ...parts.folder),
  );
}

/** The notes written in the call, in full or as written when some were written out. */
function notes(written: Note[], { filled, swapNotes }: WriteupParts): HTMLElement {
  const swap = el(
    "button",
    { type: "button", class: "writeup-swap", ...tipMore(filled ? "Show the notes as you wrote them" : "Show short notes written out in full, from what was said") },
    filled ? "As written" : "In full",
  );
  swap.addEventListener("click", swapNotes);
  return el(
    "section",
    { class: "paper live-notes writeup-notes", "aria-label": "Your notes" },
    el("h3", {}, "Your notes", written.some((note) => note.filled) ? swap : null),
    el(
      "ul",
      {},
      ...written.map((note) => el("li", {}, el("span", { class: "at" }, note.at === null ? "Before" : turnTime(note.at)), el("span", {}, filled && note.filled ? note.filled : note.text))),
    ),
  );
}
