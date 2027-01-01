/**
 * The ⌥S note pop-up's page: one day's note, today when ⌥S opens it, the day picked when the
 * window's Add note or Edit note does. ‹ and › step a day back and on, and Today
 * comes back; the note saves 500 ms after the last keystroke and when the pop-up hides; Esc and
 * × hide it; ↗ opens Utter's window; Copy copies the note. Dictation lands at its cursor. Tab and
 * Shift-Tab indent and outdent, Enter on a list item starts the next (`editor.ts`). Under the
 * note, the notes typed in each of the day's meetings, read-only, with Open ↗ to its write-up
 * (`meetings.ts`); the pop-up never writes a meeting.
 */
import "../overlay/tokens.css";
import "../overlay/motion.css";
import "./Note.css";
import { listen } from "@tauri-apps/api/event";
import { commands, type DayMeetingNotes, type DayNote } from "../bindings";
import { ask } from "../main/ask";
import { type Edit, indent, newline, outdent, replacement } from "./editor";
import { blocks } from "./meetings";
import { el, fill } from "../main/el";
import { holdKeyName } from "../main/key-label";
import { MONTHS } from "../main/months";
import { takeDictation } from "../main/typed";
import { followTheme } from "../overlay/look";

const root = document.getElementById("root");
if (!root) throw new Error("note.html has no #root");

/** How long after the last keystroke the note saves. */
const SAVE_MS = 500;
/** How often the day's meetings' notes are read again while the pop-up has the keyboard: one was
 * typed in a call, or a meeting was written up, renamed or deleted. */
const MEETINGS_MS = 3000;
const WEEKDAYS = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/** The day shown, and whether it is today. */
let date = "";
let today = true;
/** The note as last saved or read, to know whether there is anything to save. */
let saved = "";
let saveTimer = 0;
/** Whether a line was added elsewhere that the field does not show yet: a save brings it. */
let behind = false;
/** The save being written, if one is: another waits for it rather than start beside it. */
let saving: Promise<void> | null = null;
/** Why the last save failed, shown until one succeeds; null when it saved. */
let failed: string | null = null;
/** How long to wait before trying a failed save again; doubles each time, up to a minute. */
let retryMs = SAVE_MS;
const RETRY_MAX_MS = 60_000;
/** The meeting blocks drawn, to draw them again only when they changed. */
let drawnMeetings = "";

const field = el("textarea", {
  class: "note-text",
  placeholder: "Type to start",
  spellcheck: "true",
  "aria-label": "Note",
  title: "Tab indents a line, Shift-Tab outdents it, and Enter on a list item starts the next.",
});
// Until the first note is read, what was typed would have no day to be saved to.
field.readOnly = true;
const dayName = el("span", { class: "note-day" });
const dayDate = el("span", { class: "note-date" });
const todayChip = el("button", { type: "button", class: "note-today" }, "Today");
const savedLine = el("span", { class: "note-saved", role: "status" });
const MOD = navigator.userAgent.includes("Mac") ? "⌘" : "Ctrl+";
const SHIFT = navigator.userAgent.includes("Mac") ? "⇧" : "Shift+";
const back = iconButton("The day before", `${MOD}[`, "M15 18l-6-6 6-6", () => void open(dayBefore(date)));
const next = iconButton("The day after", `${MOD}]`, "M9 6l6 6-6 6", () => void open(dayAfter(date)));
const openUtter = iconButton("Open Utter", `${MOD}O`, "M3 5h18v14H3zM3 9h18M6 7h.01M8.5 7h.01", () => void openWindow());
const close = iconButton("Hide", "Esc", "M6 6l12 12M18 6L6 18", () => void hide());
const copy = el("button", { type: "button", class: "note-copy", title: `Copy the note (${MOD}${SHIFT}C)` }, svg("M9 9h11v11H9zM5 15H4V4h11v1"), "Copy");
const meetingsPart = el("section", { class: "note-meetings", "aria-label": "Meeting notes", hidden: true });
/** The note's text up to the cursor, laid out as the field lays it out, to find the cursor's
 * line: the field grows with its text, so the body, not the field, scrolls to it. */
const mirror = el("div", { class: "note-text note-mirror", "aria-hidden": "true" });
const body = el("div", { class: "note-body" }, field, meetingsPart, mirror);

todayChip.title = "Back to today";
todayChip.addEventListener("click", () => void open("today"));
copy.addEventListener("click", () => void copyNote());
field.addEventListener("input", () => {
  fitField();
  revealCursor();
  window.clearTimeout(saveTimer);
  drawSaved();
  saveTimer = window.setTimeout(() => void save(), SAVE_MS);
});
field.addEventListener("keydown", (event) => {
  if (event.isComposing || event.metaKey || event.ctrlKey || event.altKey) return;
  const { value, selectionStart: start, selectionEnd: end } = field;
  let edit: Edit | null = null;
  if (event.key === "Tab") {
    // Tab indents here; it does not move to the buttons.
    event.preventDefault();
    edit = event.shiftKey ? outdent(value, start, end) : indent(value, start, end);
  } else if (event.key === "Enter" && !event.shiftKey) {
    edit = newline(value, start, end);
    if (edit) event.preventDefault();
  }
  if (edit) apply(edit);
});
// The buttons' keys, from the field too: Tab indents there, so it never reaches them.
document.addEventListener("keydown", (event) => {
  // Esc while an input method composes a word belongs to it, not to the pop-up.
  if (event.key === "Escape" && !event.isComposing) {
    event.preventDefault();
    void hide();
    return;
  }
  const mod = navigator.userAgent.includes("Mac") ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey;
  if (!mod || event.altKey || event.isComposing) return;
  const key = event.key.toLowerCase();
  let act: (() => void) | null = null;
  if (key === "[" && !event.shiftKey) act = () => void open(dayBefore(date));
  else if (key === "]" && !event.shiftKey) act = () => void (today ? undefined : open(dayAfter(date)));
  else if (key === "o" && !event.shiftKey) act = () => void openWindow();
  else if (key === "c" && event.shiftKey) act = () => void copyNote();
  if (act) {
    event.preventDefault();
    act();
  }
});
// Another app came forward and the pop-up hid: what was typed is kept.
window.addEventListener("blur", () => void save());

fill(
  root,
  el(
    "div",
    { class: "note-card", role: "dialog", "aria-label": "Note" },
    el("div", { class: "note-top", "data-tauri-drag-region": true }, back, next, dayName, dayDate, todayChip, el("span", { class: "grow", "data-tauri-drag-region": true }), openUtter, close),
    body,
    el("div", { class: "note-foot" }, savedLine, copy),
  ),
);

/** Puts `edit` in the field as typing would: only the stretch that changed is replaced, through
 * `insertText` (or `delete`), so ⌘Z undoes it and the input event saves it. */
function apply(edit: Edit) {
  const { from, to, insert } = replacement(field.value, edit.text);
  if (from !== to || insert !== "") {
    field.setSelectionRange(from, to);
    document.execCommand(insert === "" ? "delete" : "insertText", false, insert);
  }
  field.setSelectionRange(edit.start, edit.end);
}

/** Shows `day`'s note (`today`, or a date), the cursor at its end. A note that does not save
 * stays shown, its reason on the foot line, so what was typed is never replaced. */
async function open(day: string) {
  await save();
  if (failed !== null) return;
  const answer = await ask<DayNote>({ cmd: "note.get", args: { date: day } });
  if (!answer.ok) {
    // With no note read yet there is no day to save to: nothing is typed until one is.
    savedLine.textContent = `Couldn't read the note (${answer.error.replace(/\.$/, "")}).${date ? "" : " Press Today to try again."}`;
    return;
  }
  field.readOnly = false;
  // Typed while the day was read: saved first.
  if (field.value !== saved) return open(day);
  const changedDay = answer.data.date !== date;
  show(answer.data);
  if (changedDay) drawMeetings([]);
  field.focus();
  field.setSelectionRange(field.value.length, field.value.length);
  void readMeetings();
}

/** Reads the notes of the shown day's meetings again, and draws them if they changed. */
async function readMeetings() {
  const day = date;
  if (!day) return;
  const answer = await commands.noteMeetingNotes(day);
  if (answer.status !== "ok" || day !== date) return;
  drawMeetings(blocks(answer.data));
}

/** Draws a block for each meeting with notes under the day note; none, and the note alone
 * fills the pop-up as before. */
function drawMeetings(blocks: DayMeetingNotes[]) {
  const key = JSON.stringify(blocks);
  if (key === drawnMeetings) return;
  drawnMeetings = key;
  meetingsPart.hidden = blocks.length === 0;
  body.classList.toggle("with-meetings", blocks.length > 0);
  fill(
    meetingsPart,
    blocks.length > 0 && el("div", { class: "note-meetings-label" }, `Notes from ${blocks.length === 1 ? "the call" : `${blocks.length} calls`} · read-only`),
    ...blocks.map((block) => {
      const openIt = el("button", { type: "button", class: "note-meeting-open", title: "Open its write-up in Utter" }, "Write-up");
      openIt.addEventListener("click", () => void ask({ cmd: "window.open", args: { page: `meeting:${block.id}` } }));
      return el(
        "article",
        { class: "note-meeting" },
        el("div", { class: "note-meeting-head" }, el("span", { class: "note-meeting-title" }, block.title), el("span", { class: "note-meeting-time" }, block.time), openIt),
        el("ul", {}, ...block.notes.map((text) => el("li", {}, text))),
      );
    }),
  );
  fitField();
}

/** Scrolls the body so the cursor's line shows, as the field would scroll itself if it did not
 * grow with its text. */
function revealCursor() {
  if (meetingsPart.hidden) return;
  mirror.style.width = `${field.clientWidth}px`;
  const marker = el("span", {}, "\u200b");
  fill(mirror, field.value.slice(0, field.selectionEnd), marker);
  const top = field.offsetTop + marker.offsetTop;
  const bottom = top + marker.offsetHeight;
  if (bottom > body.scrollTop + body.clientHeight) body.scrollTop = bottom - body.clientHeight;
  else if (top < body.scrollTop) body.scrollTop = top;
}

/** With meetings under it, the day note is as tall as its text, so they sit right under it;
 * alone, it fills the pop-up. */
function fitField() {
  if (meetingsPart.hidden) {
    field.style.height = "";
    return;
  }
  // Measured at its smallest, which would pull the body's scroll back; put back after.
  const scrolled = body.scrollTop;
  field.style.height = "auto";
  field.style.height = `${field.scrollHeight}px`;
  body.scrollTop = scrolled;
}

function show(note: DayNote) {
  date = note.date;
  today = note.today;
  saved = note.text;
  behind = false;
  field.value = note.text;
  fitField();
  const at = new Date(`${note.date}T12:00:00`);
  dayName.textContent = note.today ? "Today" : WEEKDAYS[at.getDay()];
  // The year only when it is not this one.
  const year = at.getFullYear() === new Date().getFullYear() ? "" : ` ${at.getFullYear()}`;
  dayDate.textContent = `· ${note.today ? `${WEEKDAYS[at.getDay()].slice(0, 3)} ` : ""}${at.getDate()} ${MONTHS[at.getMonth()]}${year}`;
  todayChip.hidden = note.today;
  // There is no note after today.
  next.hidden = note.today;
  drawSaved();
}

/** Writes the note if it changed here or elsewhere since it was read or saved, once any save under way is done:
 * that one wrote the text as it was when it began, so what was typed since is written after
 * it. A failure stays on the foot line until a save succeeds, and is tried again less and less
 * often. */
async function save() {
  window.clearTimeout(saveTimer);
  for (;;) {
    while (saving) await saving;
    if (!date || (field.value === saved && !behind)) return;
    saving = write(date, field.value).finally(() => (saving = null));
    await saving;
    if (failed !== null) return;
  }
}

async function write(day: string, text: string) {
  const answer = await ask<DayNote>({ cmd: "note.set", args: { date: day, text, was: saved } });
  if (answer.ok) {
    saved = answer.data.text;
    behind = false;
    // A line added elsewhere comes back under what was typed: put there, the cursor stays.
    const added = saved.slice(text.length);
    if (added) {
      field.setRangeText(added, field.value.length, field.value.length, "preserve");
      fitField();
    }
    failed = null;
    retryMs = SAVE_MS;
  } else {
    failed = answer.error;
    retryMs = Math.min(retryMs * 2, RETRY_MAX_MS);
  }
  drawSaved();
  // Typed while it saved, or it failed: save again.
  if (field.value !== saved) saveTimer = window.setTimeout(() => void save(), failed ? retryMs : SAVE_MS);
}

function drawSaved() {
  savedLine.classList.toggle("problem", failed !== null);
  if (failed !== null) {
    savedLine.textContent = `Couldn't save (${failed.replace(/\.$/, "")}). Your text is still here; trying again.`;
    return;
  }
  if (field.value !== saved) {
    savedLine.textContent = "Saving…";
    return;
  }
  // A note never written says nothing about saving.
  if (saved === "") {
    savedLine.textContent = "";
    return;
  }
  const at = new Date(`${date}T12:00:00`);
  savedLine.textContent = today ? "Saved to today" : `Saved to ${at.getDate()} ${MONTHS[at.getMonth()]}`;
}

/** Hides the pop-up once the note is saved; a note that does not save keeps it open, its
 * reason on the foot line. */
async function hide() {
  await save();
  if (failed !== null) return;
  await commands.noteHide();
}

function openWindow() {
  return ask({ cmd: "window.open", args: { page: "last" } });
}

async function copyNote() {
  try {
    await navigator.clipboard.writeText(field.value);
    flash(copy, "Copied");
  } catch {
    flash(copy, "Not copied");
  }
}

/** Says `words` on `button` for a moment, then its own words again. */
function flash(button: HTMLButtonElement, words: string) {
  const label = button.lastChild;
  if (!(label instanceof Text)) return;
  const was = "Copy";
  label.data = words;
  window.setTimeout(() => (label.data = was), 1200);
}

/** The field's hint names the hold key as set, or none when dictation by holding is off. */
async function drawHint() {
  const key = await holdKeyName();
  field.placeholder = key ? `Type, or hold ${key} and speak` : "Type to start";
}

/** The day before `day`, `YYYY-MM-DD`. */
function dayBefore(day: string): string {
  return dayMoved(day, -1);
}

/** The day after `day`, `YYYY-MM-DD`. */
function dayAfter(day: string): string {
  return dayMoved(day, 1);
}

/** `day` moved by `days`, `YYYY-MM-DD`. */
function dayMoved(day: string, days: number): string {
  const at = new Date(`${day}T12:00:00`);
  at.setDate(at.getDate() + days);
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${at.getFullYear()}-${pad(at.getMonth() + 1)}-${pad(at.getDate())}`;
}

function iconButton(label: string, key: string, d: string, act: () => void): HTMLButtonElement {
  const made = el("button", { type: "button", class: "note-icon", "aria-label": label, title: `${label} (${key})` }, svg(d));
  made.addEventListener("click", act);
  return made;
}

/** A line icon in the text's colour (icons on a 24-unit grid). */
function svg(d: string): SVGSVGElement {
  const made = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  for (const [name, value] of Object.entries({ viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", "stroke-width": "1.75", "stroke-linecap": "round", "stroke-linejoin": "round", "aria-hidden": "true" })) {
    made.setAttribute(name, value);
  }
  const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
  path.setAttribute("d", d);
  made.append(path);
  return made;
}

takeDictation();
// The theme in settings.toml, and each change to it, at once.
followTheme();
// Made by Add note or Edit note on another day: that day.
void open(new URLSearchParams(location.search).get("date") ?? "today");
// Shown again: by ⌥S back to today, by the window's Add note or Edit note on its day; the
// cursor at the end.
void listen<string | null>("note-shown", (event) => {
  void open(event.payload ?? "today");
  void drawHint();
});
void drawHint();
// A meeting's notes changed or it was written up: asked again while the pop-up is in use.
window.setInterval(() => {
  if (document.hasFocus()) void readMeetings();
}, MEETINGS_MS);
// Added to elsewhere (`utter note add`): with the keyboard here or something unsaved, a save
// brings the line and leaves the cursor; else the note is read again.
void listen<string>("note-changed", async (event) => {
  if (event.payload !== date) return;
  // This pop-up's own save is told here too, before its answer.
  while (saving) await saving;
  const answer = await ask<DayNote>({ cmd: "note.get", args: { date: event.payload } });
  if (!answer.ok || saving || answer.data.date !== date || answer.data.text === saved) return;
  if (field.value === saved && !document.hasFocus()) return show(answer.data);
  behind = true;
  void save();
});
