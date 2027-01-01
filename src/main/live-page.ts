/**
 * The page of the meeting recording: the call's name and its clock in a heading, with each side's
 * level and Stop; under it the transcript as it is said, with a question about the call at its
 * foot; and beside that the day's note over your notes, a paper standing on the window's bottom
 * line. Once stopped, the clock holds and the page says it is being written up.
 */
import { el, icon, type Child } from "./el";
import { tip } from "./tip";
import type { LiveWords } from "./live-words";
import { orUntitled, timestamp, type Live } from "./meetings";
import "./live-page.css";

/** A warning: a triangle with a mark in it. */
const WARNING = "M12 3l9.5 17h-19zM12 10v4M12 17.5v.01";

/** What the page is made with: the clock now, the fields it keeps between drawings, the answer to
 * a question asked and the day's note, both drawn by the Meeting page, and what Stop does. */
export interface LiveParts {
  seconds: number;
  question: HTMLInputElement;
  note: HTMLInputElement;
  answer: Child;
  dayNote: HTMLElement;
  said: Child;
  words: LiveWords;
  stop: () => void;
}

/** Draws the page into `root`. */
export function drawLivePage(root: HTMLElement, live: Live, parts: LiveParts) {
  const { words } = parts;
  const recording = live.phase === "recording";
  words.scrolled();
  words.sync(live);
  const transcript = el("div", { class: "live-lines", role: "region", "aria-label": "Transcript", tabindex: "0" });
  drawTurns(transcript, live, words);
  const jump = el("button", { type: "button", class: "btn main small live-jump" }, "Back to now");
  root.replaceChildren(
    el(
      "div",
      { class: "live-page" },
      heading(live, parts),
      el(
        "div",
        { class: "live-body" },
        el(
          "section",
          { class: "live-transcript" },
          ...(recording ? live.warnings.map(warning) : []),
          recording && live.off ? warning(`Live transcription is off: ${live.off}. The recording goes on.`) : null,
          el("div", { class: "live-scroll" }, transcript, jump),
          parts.answer,
          recording ? el("label", { class: "live-ask" }, parts.question) : null,
        ),
        el("aside", { class: "live-side" }, parts.dayNote, notes(live, parts.note)),
      ),
      parts.said,
    ),
  );
  const list = root.querySelector(".live-notes ul");
  if (list) list.scrollTop = list.scrollHeight;
  words.attach(transcript, jump);
}

function heading(live: Live, parts: LiveParts): HTMLElement {
  const recording = live.phase === "recording";
  const title = orUntitled(live.title);
  const stop = el("button", { type: "button", class: "btn main live-stop", ...tip("Stop the recording", "Ctrl+S"), "aria-keyshortcuts": "ctrl+s" }, el("i", { "aria-hidden": "true" }), "Stop");
  stop.addEventListener("click", parts.stop);
  return el(
    "header",
    { class: "live-head" },
    el(
      "div",
      { class: "live-say" },
      el("h2", { class: "day-title" }, el("span", { class: "live-title", ...tip(title) }, title), " ", el("span", { class: "day-second live-clock" }, timestamp(parts.seconds))),
      el("p", { class: live.failure ? "live-state problem" : "live-state" }, stateLine(live), recording ? el("span", { class: "meters" }) : null),
    ),
    recording ? stop : null,
  );
}

/** What is happening to the call, under its name. */
export function stateLine(live: Pick<Live, "phase" | "app" | "failure">): string {
  if (live.failure) return live.failure;
  switch (live.phase) {
    case "recording":
      return live.app ? `Recording, on ${live.app}` : "Recording";
    case "stopped":
    case "transcribing":
      return "Transcribing, then the summary is written. It opens here when it is done.";
    case "done":
      return "Done";
    case "failed":
      return "Not transcribed";
  }
}

/** A row of the transcript: the line `key` (`you` and `them` are what each side is saying now),
 * with the speaker named once for the lines they say one after another. */
export interface Turn {
  key: string;
  who: string;
  same: boolean;
  at: string;
  text: string;
}

export function turnsOf(live: Pick<Live, "lines" | "saying">): Turn[] {
  const rows: Turn[] = [];
  const row = (key: string, who: string, at: string, text: string) => rows.push({ key, who, same: who === rows.at(-1)?.who, at, text });
  live.lines.forEach((line, i) => row(String(i), line.you ? "You" : (line.name ?? "Them"), timestamp(line.at), line.text));
  if (live.saying.you) row("you", "You", "now", live.saying.you);
  if (live.saying.them) row("them", "Them", "now", live.saying.them);
  return rows;
}

/** What a row shows, by which one already drawn is known to be still right. The words being said
 * are left out: they flow into the row there is. */
export function turnSign(turn: Turn): string {
  return JSON.stringify([turn.key, turn.who, turn.same, turn.at, turn.key === "you" || turn.key === "them" ? null : turn.text]);
}

/** Draws into `box` only the rows that changed, so text selected in the others stays selected. */
function drawTurns(box: HTMLElement, live: Live, words: LiveWords) {
  const turns = turnsOf(live);
  if (turns.length === 0) {
    box.replaceChildren(el("p", { class: "live-empty" }, live.phase === "recording" ? "Listening. Words appear here as they are said." : "Nothing was said."));
    return;
  }
  turns.forEach((turn, i) => {
    const there = box.children[i] as HTMLElement | undefined;
    const sign = turnSign(turn);
    if (there?.dataset.sign === sign) return;
    const { who, same, at, key, text } = turn;
    const row = el("div", { class: same ? "live-turn same" : "live-turn", "data-sign": sign }, el("span", { class: "who", ...tip(who) }, same ? "" : who), words.words(key, text), el("span", { class: "at" }, at));
    if (there) there.replaceWith(row);
    else box.append(row);
  });
  while (box.children.length > turns.length) box.lastElementChild?.remove();
}

/** Takes new words into the page already drawn in `root`, leaving its buttons and fields as they
 * are: one replaced between a press and its release would not be clicked. False when the page is
 * not there. */
export function updateLiveWords(root: HTMLElement, live: Live, words: LiveWords): boolean {
  const box = root.querySelector<HTMLElement>(".live-lines");
  if (!box) return false;
  words.scrolled();
  words.sync(live);
  drawTurns(box, live, words);
  words.goOn();
  return true;
}

function warning(text: string): HTMLElement {
  return el("p", { class: "live-warning" }, icon([WARNING]), el("span", {}, text));
}

function notes(live: Live, field: HTMLInputElement): HTMLElement {
  const written = live.notes.map((note) => el("li", {}, el("span", { class: "at" }, note.at === null ? "Before" : timestamp(note.at)), el("span", {}, note.text)));
  return el(
    "section",
    { class: "paper live-notes", "aria-label": "Your notes" },
    el("h3", {}, "Your notes"),
    written.length > 0 ? el("ul", {}, ...written) : el("p", { class: "live-notes-empty" }, "What you write here goes into the summary."),
    el("label", { class: "live-write" }, field),
  );
}
