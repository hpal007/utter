/**
 * The Meeting page, in three views. Before a call: the meetings recorded, all or one folder's,
 * and Record. While one records: its transcript as it is said, each side's level, and its notes.
 * After: its write-up, the summary or the transcript in turns, who spoke how much, the notes as
 * written or filled in, a far-side speaker named by a click, and its recording to play from any turn.
 */
import { listen } from "@tauri-apps/api/event";
import {
  commands,
  events,
  type Calendar_Serialize as Calendar,
  type DayNote,
  type Folder,
  type Check_Serialize as Check,
  type Fix,
  type LiveEvent_Serialize as LiveEvent,
  type MeetingRow_Serialize as MeetingRow,
  type MeetingStatus_Serialize as MeetingStatus,
  type Speaker,
  type WriteUp_Serialize as WriteUp,
} from "../bindings";
import { ask } from "./ask";
import { MOD, SIGN_IN_WINDOW, TRASH_NAME } from "./choices";
import { keyed, WAIT_MS } from "./controls";
import { el, fill, icon, keepFocus, type Child } from "./el";
import { setTip, tip, tipMore } from "./tip";
import { keepTab } from "./focus";
import { arrive, leave, MOVE_MS, shownAt } from "./motion";
import {
  applyLive,
  type MeetingTab,
  tasksText,
  busyWith,
  transcribeAgain,
  dayKey,
  dayTop,
  noteEmpty,
  noteTitle,
  summaryText,
  orUntitled,
  timestamp,
  turnAt,
  upcoming,
  weekGroup,
  matchesFilter,
  rowDay,
  rowLine,
  inFolder,
  METER,
  YOU,
  type DayTop,
  type Live,
} from "./meetings";
import type { Key, Page } from "./page";
import { meetingsTop } from "./meetings-top";
import { pageHead } from "./page-head";
import { MeetingPlayer, SKIP } from "./player";
import { drawLivePage, updateLiveWords } from "./live-page";
import { LiveWords } from "./live-words";
import { drawWriteupPage, markHeard, markTask, turnRows, writeupScroller } from "./writeup-page";
import { RecordingClock } from "./recording-clock";
import { deleteMenu, deleting } from "./meeting-delete";
import { fileMeeting, filing, folderMenu, manageFolders } from "./meeting-folders";

/** How often the page asks whether a meeting started, while it shows the list. */
const STATUS_MS = 3000;

/** How often the calendar is read again. */
const CALENDAR_MS = 60_000;

/** How often a write-up still being written is asked for again. */
const WRITING_MS = 3000;

/** How long a line saying what was done stays. */
const SAID_MS = 4000;

/** Three dots: the write-up's More menu. */
const MORE = "M5 12h.01M12 12h.01M19 12h.01";
const FOLDER = "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z";
const CHEVRON = "M6 9l6 6 6-6";
const CROSS = "M6 6l12 12M18 6L6 18";
/** Manage folders: a pencil. */
const PENCIL = "M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z";

type View = { kind: "list" } | { kind: "live" } | { kind: "writeup"; id: string };

/** A question asked about the meeting recording (`meeting.ask`), and its answer once it comes;
 * shown until the next question, Esc or the end of the call, and never saved. */
type Asked = { id: string; question: string; answer: string | null; problem: string | null };

export class MeetingPage implements Page {
  readonly title = "Meeting";
  readonly root = el("div", { class: "meeting-page" });
  /** The top bar's breadcrumb: Meetings, then the meeting's folder on a write-up. */
  readonly crumb = el("span", { class: "crumbs" });
  readonly keys: Key[] = [
    ["n", "write a note for the meeting recording; enter keeps it"],
    ["ctrl+r", "record a meeting now"],
    ["ctrl+s", "stop the recording"],
    ["↑ ↓", "move among the meetings; in a write-up, scroll"],
    ["enter, click", "open the meeting selected, or the one clicked"],
    ["esc, ←", "back to the meetings"],
    [`${MOD}[, ${MOD}←`, `from a write-up or a live call to Meetings home; ${MOD}[ even while typing`],
    ["s, click a name", "name a far-side speaker: one offered, or one typed"],
    ["c, a", "copy the write-up as Markdown; copy the action items"],
    ["t", "transcribe it again, when it was not transcribed"],
    ["p, click a time", "play the recording, or pause it; a turn's time plays from there"],
    ["v", "hear both sides, yours alone, or theirs alone"],
    // The keys "," and ".": ", " stands between two keys.
    [",, .", `back or ahead ${SKIP} s`],
  ];

  private view: View = { kind: "list" };
  private status: MeetingStatus | null = null;
  private calendar: Calendar | null = null;
  private calendarRead = false;
  /** What the top of the list said when it was drawn, to draw it again once the time changes it. */
  private topShown = "";
  private meetings: MeetingRow[] = [];
  /** Whether the meetings were ever read, before which there may be some. */
  private listed = false;
  /** The view drawn last, so that another one comes in from its side. */
  private drawnView = "list";
  /** The meeting just deleted, still closing up in its place in the list; and the one just kept,
   * opening again. `at` is when that began, `tall` its row's height and its group's. */
  private closing: { meeting: MeetingRow; index: number; at: number; tall: Tall } | null = null;
  private opening: { id: string; at: number | null; tall: Tall } | null = null;
  private at = 0;
  private live: Live | null = null;
  /** The clock on the tab, which runs whether or not the page is shown. */
  private readonly recording = new RecordingClock();
  /** The live transcript's words as they flow in, and where it is scrolled. */
  private readonly words = new LiveWords();
  private following = false;
  /** The row closed last and how tall it was, for Undo. */
  private closed: { id: string; tall: Tall } | null = null;
  /** Whether the next event is the first of a `meeting.live` stream. */
  private streamStart = false;
  private writeup: WriteUp | null = null;
  /** Whether a write-up's notes read in full, where they were written out, or as written. */
  private filled = true;
  /** The tab picked by hand on the meeting open, until another meeting (or its write-up) opens. */
  private tab: MeetingTab | null = null;
  /** The day whose note is being read for the live page, so it is asked once. */
  private dayNoteAsked: string | null = null;
  /** The day's note of the meeting shown, read-only: it is written only in the
   * ⌥S pop-up, which its Add note or Edit note opens on that day. */
  private readonly dayNoteView = el("div", { class: "day-note-view" });
  /** The note's pencil (Add note or Edit note), in the card's head beside its title. */
  private readonly noteEdit = el("span", { class: "note-edit" });
  /** The day the note shown is of, `YYYY-MM-DD`, once read; its text, or why it was not read. */
  private dayNoteFor: string | null = null;
  private dayNoteText = "";
  private dayNoteError: string | null = null;
  /** Whether the arrow keys moved the selection, which only then shows: at rest no row is
   * filled, and the pointer's row shows by its hover alone. */
  private keyed = false;
  /** The list's filter: it keeps the meetings with every word typed in their title, gist or app. */
  private readonly filter = el("input", {
    type: "search",
    class: "typed meetings-filter",
    placeholder: "Filter by title, gist or app  (/)",
    "aria-label": "Filter meetings",
    "aria-keyshortcuts": "/",
    spellcheck: "false",
  });
  private naming: { speaker: Speaker; offered: string[]; typed: string; at: number } | null = null;
  /** The meeting folders, A to Z, and the one picked in the header's tabs, whose meetings alone
   * the list shows; kept while the window is open. */
  private folders: Folder[] = [];
  private chosenFolder: string | null = null;
  private problem: string | null = null;
  /** Why the write-up opened was not read, until it is. */
  private writeupProblem: string | null = null;
  private said: string | null = null;
  /** Why the recording asked for last did not start, until that is seen to. */
  private refused: { why: string; fix: Fix } | null = null;
  private saidTimer = 0;
  /** When the line said, the refusal or the naming sheet was first shown. */
  private saidAt = 0;
  private refusedAt = 0;
  /** The meeting deleted last, which the app holds for Undo until it goes to the Trash. */
  private held: { id: string; title: string } | null = null;
  private visible = false;
  /** Whether a recording was asked for and has not answered yet. */
  private starting = false;
  /** The meeting Transcribe again runs on, until it answers. */
  private redoing: string | null = null;
  /** How far the list is scrolled, kept while it is redrawn or another page is shown. */
  private listTop = 0;
  /** Tells the window the page has what it shows (`firstRead`). */
  private readFirst: () => void = () => {};
  private statusTimer = 0;
  private calendarTimer = 0;
  private writingTimer = 0;
  /** Draws the wait for a write-up slow to open. */
  private waitTimer = 0;
  private clockTimer = 0;
  /** Where the recording was heard last, to mark the turn being said; `null` before playing. */
  private heardAt: number | null = null;
  private readonly player = new MeetingPlayer((at) => {
    this.heardAt = at;
    this.markTurn();
  });

  private readonly note = el("input", {
    type: "text",
    class: "note-field",
    placeholder: "Write a note…",
    "aria-label": "A note",
    spellcheck: "true",
  });

  private asked: Asked | null = null;
  private readonly question = el("input", {
    type: "text",
    class: "note-field",
    placeholder: "Ask about this call…",
    "aria-label": "A question about this call",
    spellcheck: "true",
  });

  constructor() {
    void events.meetingDeleted.listen(({ payload }) => this.deleteEnded(payload.id, payload.problem));
    // Each word typed narrows the list at once; Escape clears it and gives the keys back.
    this.filter.addEventListener("input", () => {
      this.at = 0;
      this.keyed = false;
      this.root.querySelector(".meetings-wrap")?.replaceWith(this.meetingRows());
    });
    this.filter.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        this.filter.value = "";
        this.filter.blur();
        this.draw();
      } else if (event.key === "ArrowDown" || event.key === "Enter") {
        event.preventDefault();
        (this.root.querySelector(".meetings") as HTMLElement | null)?.focus({ preventScroll: true });
      }
    });
    // The ⌥S pop-up or `utter note` changed a note: the note shown.
    void listen<string>("note-changed", (event) => {
      if (event.payload === this.dayNoteFor) void this.readDayNote(keyMs(event.payload));
    });
    this.note.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        void this.keepNote();
      } else if (event.key === "Escape") {
        event.preventDefault();
        this.note.value = "";
        this.note.blur();
      }
    });
    this.question.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        void this.askLive();
      } else if (event.key === "Escape") {
        event.preventDefault();
        this.question.value = "";
        this.question.blur();
        this.clearAnswer();
      }
    });
    this.draw();
    void this.readFolders();
    void this.followRecording();
  }

  /** The tab's mark: the clock while a meeting records. */
  badge(): string | null {
    return this.recording.badge(Date.now());
  }

  /** Keeps the tab's clock by what the app says as a recording starts and stops, from the one
   * already running when the window opens. */
  private async followRecording() {
    let told = false;
    await events.meetingRecording.listen(({ payload }) => {
      told = true;
      this.recording.told(payload.seconds, Date.now());
      // Started from a banner or the menu bar meanwhile.
      if (payload.seconds !== null && this.refused) this.unrefuse();
    });
    const status = await ask<MeetingStatus>({ cmd: "meeting.status" });
    // A start or stop heard meanwhile is newer than this answer.
    if (status.ok && !told) this.recording.told(status.data.recordingSeconds, Date.now());
  }

  firstRead(): Promise<unknown> | null {
    if (this.listed || this.view.kind !== "list") return null;
    // Asked for by `shown`, which follows; the calendar and the folders are on the page's top.
    return new Promise((read) => (this.readFirst = () => read(null)));
  }

  shown() {
    const again = !this.visible;
    this.visible = true;
    // Back from another page: the transcript at its newest words again.
    if (this.view.kind === "live") {
      this.words.open();
      this.draw();
    }
    // A list drawn while another page was shown could not be scrolled then.
    const home = this.root.querySelector(".home");
    if (home && again) home.scrollTop = this.listTop;
    void Promise.all([this.askStatus(true), this.readCalendar()]).then(() => this.readFirst());
    window.clearInterval(this.statusTimer);
    this.statusTimer = window.setInterval(() => {
      if (document.visibilityState === "visible") void this.askStatus(false);
    }, STATUS_MS);
    window.clearInterval(this.calendarTimer);
    this.calendarTimer = window.setInterval(() => void this.readCalendar(), CALENDAR_MS);
    window.clearInterval(this.clockTimer);
    this.clockTimer = window.setInterval(() => {
      if (this.live?.phase !== "recording") return;
      if (this.view.kind === "live") this.drawClock();
      else if (this.view.kind === "list") {
        const clock = this.root.querySelector(".day-second");
        if (clock) clock.textContent = timestamp(this.clock());
      }
    }, 500);
  }

  hidden() {
    this.keepPlace();
    this.visible = false;
    window.clearInterval(this.statusTimer);
    window.clearInterval(this.calendarTimer);
    window.clearInterval(this.clockTimer);
    this.player.pause();
  }

  focused() {
    if (this.visible) void this.askStatus(false);
    // Back from the OS's page, the microphone may be on.
    if (this.refused?.fix === "allowMicrophone") void this.microphoneOn(false);
    // The ⌥S pop-up may have written the day's note meanwhile.
    if (this.view.kind === "writeup" && this.writeup) void this.readDayNote(this.writeup.started_ms);
  }

  /** Opens the list of meetings even while one records, as the menu bar's All meetings does. */
  showList() {
    this.player.unload();
    this.heardAt = null;
    this.view = { kind: "list" };
    this.draw();
  }

  key(event: KeyboardEvent): boolean {
    if (this.naming || deleting() || filing()) return false;
    const control = event.ctrlKey && !event.metaKey && !event.altKey;
    if (control && event.key === "r") {
      void this.record();
      return true;
    }
    if (control && event.key === "s") {
      void this.stop();
      return true;
    }
    if (event.metaKey || event.ctrlKey || event.altKey) return false;
    if (event.key === "n" && this.view.kind === "live") {
      this.note.focus();
      return true;
    }
    if (this.view.kind === "list") {
      switch (event.key) {
        case "ArrowDown":
        case "j":
          this.select(this.at + 1);
          return true;
        case "ArrowUp":
        case "k":
          this.select(this.at - 1);
          return true;
        case "Enter":
          if (this.filtered()[this.at]) void this.open(this.filtered()[this.at].id);
          return true;
        case "/":
          this.filter.focus();
          return true;
      }
      return false;
    }
    if (event.key === "Escape" || event.key === "ArrowLeft") {
      this.showList();
      return true;
    }
    if (this.view.kind === "writeup" && this.writeup) {
      const scroller = writeupScroller(this.root);
      switch (event.key) {
        case "ArrowDown":
          scroller?.scrollBy({ top: 60 });
          return true;
        case "ArrowUp":
          scroller?.scrollBy({ top: -60 });
          return true;
        case "PageDown":
          scroller?.scrollBy({ top: 400 });
          return true;
        case "PageUp":
          scroller?.scrollBy({ top: -400 });
          return true;
        case "n":
          this.filled = !this.filled;
          this.draw();
          return true;
        case "c":
          void this.copy(this.writeup.markdown, "The write-up is copied as Markdown.");
          return true;
        case "a":
          void this.copy(tasksText(this.writeup.tasks), "The action items are copied.");
          return true;
        case "t":
          void this.again();
          return true;
        case "p":
          this.player.toggle();
          return true;
        case "v":
          this.player.cycleSide();
          return true;
        case ",":
          this.player.skip(-SKIP);
          return true;
        case ".":
          this.player.skip(SKIP);
          return true;
        case "s": {
          const first = this.writeup.speakers.find((speaker) => speaker.label !== YOU);
          if (first) this.name(first);
          return true;
        }
      }
    }
    return false;
  }

  private clock(): number {
    const live = this.live;
    if (!live) return 0;
    return live.phase === "recording" ? live.seconds + (Date.now() - live.toldAt) / 1000 : live.seconds;
  }

  /** Asks whether a meeting records; one that does is followed. `first` also lists the
   * meetings. */
  private async askStatus(first: boolean) {
    // What the page drew from last time; the poll redraws only when it changed, so the rows are
    // not replaced under a click (a press and its release on two different rows is no click).
    // Whether one records matters here, not for how long: the clock is drawn on its own.
    const drawn = () => JSON.stringify([this.status && { ...this.status, recordingSeconds: this.status.recordingSeconds !== null }, this.meetings, this.problem]);
    const before = drawn();
    const [status, list] = await Promise.all([
      ask<MeetingStatus>({ cmd: "meeting.status" }),
      first || this.view.kind === "list" ? ask<MeetingRow[]>({ cmd: "meeting.list" }) : null,
    ]);
    if (status.ok) {
      this.status = status.data;
      this.problem = null;
    } else this.problem = status.error;
    if (status.ok && list && !list.ok) this.problem = list.error;
    if (list?.ok) {
      // The app's list leaves the deleted meeting out, but this one may have been asked for before.
      const listed = list.data.filter((meeting) => meeting.id !== this.held?.id);
      // A meeting filed, moved or written up: the folders' counts again.
      if (first || JSON.stringify(listed) !== JSON.stringify(this.meetings)) {
        void this.readFolders();
      }
      this.meetings = listed;
      this.listed = true;
    }
    const recording = status.ok && status.data.recordingSeconds !== null;
    const writing = this.meetings.some((meeting) => meeting.status === "transcribing");
    if ((recording || writing) && !this.following) {
      void this.follow();
      if (recording && this.view.kind === "list" && first) this.goLive();
    }
    this.at = Math.min(this.at, Math.max(0, this.filtered().length - 1));
    // Only the list shows any of this: a write-up keeps what is typed or selected on it.
    if (this.view.kind === "list" && (first || drawn() !== before)) this.draw();
  }

  private async readCalendar() {
    const answer = await ask<Calendar>({ cmd: "calendar.next" });
    const calendar = answer.ok ? answer.data : null;
    // Redrawn only when the calendar said something new, as the status poll is.
    const changed = !this.calendarRead || JSON.stringify(calendar) !== JSON.stringify(this.calendar);
    this.calendar = calendar;
    this.calendarRead = true;
    // Also once the next call has begun, or the day has changed, since the list was drawn.
    if (this.view.kind === "list" && (changed || this.topSign() !== this.topShown)) this.draw();
  }

  /** The top of the list as it is now; `null` before the first meeting, when the page's header
   * says what the page is for instead. */
  private top(): DayTop | null {
    if (this.meetings.length === 0) return null;
    const live = this.live?.phase === "recording" ? this.live : null;
    return dayTop(this.meetings, this.calendar, live ? { title: live.title, seconds: this.clock() } : null);
  }

  /** What the top says, its running clock aside. */
  private topSign(): string {
    const top = this.top();
    return JSON.stringify(top && this.live?.phase === "recording" ? { ...top, second: null } : top);
  }

  /** Follows the meeting recording or being written up until its write-up ends. */
  private async follow() {
    this.following = true;
    this.streamStart = true;
    const answer = await ask<null, LiveEvent>({ cmd: "meeting.live", args: { levels: true } }, (event) => this.apply(event));
    this.following = false;
    // Refused, as when an older meeting is transcribed again: the next poll asks again, not this,
    // which would be refused at once for as long as that transcript takes.
    if (this.streamStart) return;
    const live = this.live;
    if (!answer.ok && live && live.phase !== "done" && live.phase !== "failed") {
      live.phase = "failed";
      live.failure = answer.error;
    }
    if (live && this.view.kind === "live") {
      if (live.phase === "done") await this.open(live.id);
      else this.draw();
    }
    void this.askStatus(true);
  }

  private apply(event: LiveEvent) {
    const first = this.streamStart;
    this.streamStart = false;
    const before = this.live;
    this.live = applyLive(this.live, event, first);
    const live = this.live;
    if (!live) return;
    if (event.event === "levels") {
      if (this.view.kind === "live") this.drawMeters();
      return;
    }
    if (event.event === "meeting" && live !== before) {
      if (this.view.kind === "list" && event.recording && this.visible) this.goLive();
      // A write-up shows none of it, and keeps what is typed or selected on it.
      if (this.view.kind !== "writeup") this.draw();
      return;
    }
    if (this.view.kind !== "live") return;
    // Words come several times a second: only the transcript takes them in.
    if ((event.event === "line" || event.event === "saying") && updateLiveWords(this.root, live, this.words)) return;
    this.draw();
  }

  /** Starts recording a meeting and shows it live (its Record button, ⌘K). */
  async record() {
    // Pressed again meanwhile, it would be refused over a good start.
    if (this.starting) return;
    this.starting = true;
    this.draw();
    const answer = await ask<null>({ cmd: "meeting.start", args: { follows: true } });
    this.starting = false;
    if (!answer.ok) {
      if (!answer.fix) return this.say(answer.error);
      this.refused = { why: answer.error, fix: answer.fix };
      this.refusedAt = performance.now();
      this.said = null;
      this.draw();
      return;
    }
    this.refused = null;
    // The call before is over: its page is not shown while the new one is waited for.
    if (this.live?.phase === "done" || this.live?.phase === "failed") this.live = null;
    this.goLive();
    if (!this.following) void this.follow();
    this.draw();
  }

  /** Stops the meeting recording (its Stop button, ⌘K). */
  async stop() {
    const answer = await ask<null>({ cmd: "meeting.stop" });
    this.say(answer.ok ? "Stopped; transcribing it now." : answer.error);
  }

  /** Keeps the note typed: for the meeting recording, else for the next meeting. */
  private async keepNote() {
    const text = this.note.value.trim();
    if (!text) return;
    const live = this.live;
    const recording = live && (live.phase === "recording" || live.phase === "stopped" || live.phase === "transcribing");
    const next = upcoming(this.calendar)[0];
    const answer = recording
      ? await ask<null>({ cmd: "meeting.note_for", args: { id: live.id, text } })
      : await ask<null>({ cmd: "meeting.note", args: next ? { text, event: next.id } : { text } });
    if (!answer.ok) return this.say(answer.error);
    this.note.value = "";
    if (!recording) await this.askStatus(false);
  }

  /** Asks the summary model the question typed about the meeting recording, and shows the answer
   * above the field; a newer question, or Esc, drops an answer still coming. */
  private async askLive() {
    const question = this.question.value.trim();
    const live = this.live;
    if (!question || !live || live.phase !== "recording") return;
    const asked: Asked = { id: live.id, question, answer: null, problem: null };
    this.asked = asked;
    this.question.value = "";
    this.draw();
    const answer = await ask<string>({ cmd: "meeting.ask", args: { question } });
    if (this.asked !== asked) return;
    if (answer.ok) asked.answer = answer.data;
    else asked.problem = answer.error;
    if (this.view.kind === "live") this.draw();
  }

  private clearAnswer() {
    this.asked = null;
    if (this.view.kind === "live") this.draw();
  }

  private select(index: number) {
    if (this.filtered().length === 0) return;
    this.keyed = true;
    this.at = Math.max(0, Math.min(this.filtered().length - 1, index));
    this.draw();
    this.root.querySelector(".meetings [aria-selected='true']")?.scrollIntoView({ block: "nearest" });
  }

  /** Shows the meeting recording live. */
  private goLive() {
    this.view = { kind: "live" };
    this.words.open();
  }

  /** Opens a meeting's write-up; the one recording opens its live view. */
  async open(id: string) {
    this.tab = null;
    window.clearTimeout(this.waitTimer);
    if (this.live && this.live.id === id && this.live.phase === "recording") {
      this.goLive();
      return this.draw();
    }
    this.view = { kind: "writeup", id };
    // The day's note is read again each time a write-up opens.
    this.dayNoteFor = null;
    this.dayNoteAsked = null;
    this.writeupProblem = null;
    if (this.writeup?.id === id) this.draw();
    else {
      this.writeup = null;
      this.player.unload();
      this.heardAt = null;
      // What was shown stays until the answer, unless it is slow to come.
      this.waitTimer = window.setTimeout(() => this.draw(), WAIT_MS);
    }
    await this.readWriteup(id);
  }

  private async readWriteup(id: string) {
    window.clearTimeout(this.writingTimer);
    const answer = await ask<WriteUp>({ cmd: "meeting.writeup", args: { id } });
    if (this.view.kind !== "writeup" || this.view.id !== id) return;
    window.clearTimeout(this.waitTimer);
    if (!answer.ok) {
      this.writeupProblem = answer.error;
      return this.draw();
    }
    // Asked again every few seconds while it is written up: the page is drawn again only when the
    // write-up changed, since drawing it anew is heavy for a long transcript.
    const same = this.writeupProblem === null && this.writeup?.id === id && JSON.stringify(this.writeup) === JSON.stringify(answer.data);
    this.writeupProblem = null;
    this.writeup = answer.data;
    if (!same) this.draw();
    if (answer.data.status !== "recording") {
      const playable = this.player.ready();
      await this.player.load(id, answer.data.duration_seconds ?? 0);
      // The turns' times play once the recording is found.
      if (this.view.kind === "writeup" && this.view.id === id && !playable && this.player.ready()) this.draw();
    }
    // Still being transcribed or its summary written: ask again until it is done.
    if (answer.data.writing || answer.data.status === "transcribing") {
      this.writingTimer = window.setTimeout(() => void this.readWriteup(id), WRITING_MS);
    }
  }

  /** Reads the day's note of the day `ms` falls in, and shows it. */
  private async readDayNote(ms: number) {
    const day = dayKey(ms);
    const answer = await ask<DayNote>({ cmd: "note.get", args: { date: day } });
    // Another meeting opened while it was read.
    const wanted =
      this.view.kind === "writeup" && this.writeup
        ? dayKey(this.writeup.started_ms)
        : this.view.kind === "live" && this.live
          ? liveDay(this.live)
          : null;
    if (this.dayNoteAsked === day) this.dayNoteAsked = null;
    if (day !== wanted) return;
    this.dayNoteFor = day;
    this.dayNoteText = answer.ok ? answer.data.text : "";
    this.dayNoteError = answer.ok ? null : answer.error;
    this.drawDayNote();
  }

  /** The day's note as text, with Add note on an empty day and Edit note on one with a note:
   * both open the ⌥S pop-up on that day. An empty day says so. */
  private drawDayNote() {
    const day = this.dayNoteFor;
    const written = this.dayNoteText.trim() !== "";
    const label = written ? "Edit note" : "Add note";
    const edit = el("button", { type: "button", class: "link-button home-add-note" }, label);
    edit.disabled = day === null || this.dayNoteError !== null;
    edit.addEventListener("click", () => {
      if (day) void this.openNote(day);
    });
    let shown: Child = null;
    if (this.dayNoteError) shown = el("span", { class: "home-empty" }, this.dayNoteError);
    else if (written) shown = el("p", { class: "day-note-text" }, this.dayNoteText.trim());
    else if (day !== null) shown = el("span", { class: "home-empty" }, noteEmpty(day));
    fill(this.dayNoteView, shown);
    fill(this.noteEdit, edit);
  }

  /** Draws `day`'s note as read; one not read yet shows nothing of the day before meanwhile. */
  private showDayNote(day: string) {
    if (this.dayNoteFor !== day) {
      this.dayNoteFor = null;
      this.dayNoteText = "";
      this.dayNoteError = null;
    }
    this.drawDayNote();
  }

  /** The meeting's day note in its Day's notes tab: the day, the
   * Add note or Edit note, the note or "Nothing written today". It is read the first time the tab shows it. */
  private meetingDayNote(day: string): HTMLElement {
    this.showDayNote(day);
    if (this.dayNoteFor !== day && this.dayNoteAsked !== day) {
      this.dayNoteAsked = day;
      void this.readDayNote(keyMs(day));
    }
    return el("section", { class: "home-card home-note" }, el("div", { class: "home-card-head" }, el("span", {}, noteTitle(day)), this.noteEdit), this.dayNoteView);
  }

  /** Opens the ⌥S pop-up on `day`'s note, the one place notes are written. */
  private async openNote(day: string) {
    const answer = await commands.noteOpenOn(day);
    if (answer.status === "error") this.say(`The note did not open: ${answer.error}`);
  }

  /** Says Gemma wrote the summary in Claude's place, and why; when Claude Code is signed out,
   * with a button that opens a window on `claude auth login`. Transcribe again writes it anew. */
  private stoodInLine(writeup: WriteUp): HTMLElement | null {
    const stoodIn = writeup.stood_in;
    if (!stoodIn) return null;
    if (!stoodIn.signed_out) return el("p", { class: "writeup-line problem" }, `Gemma wrote this summary: Claude could not be reached. ${stoodIn.why}`);
    const signIn = el("button", { type: "button", class: "link-button" }, "Sign in to Claude");
    signIn.addEventListener("click", () => void this.signInToClaude());
    return el("p", { class: "writeup-line problem" }, "Gemma wrote this summary: Claude's sign-in has expired. ", signIn);
  }

  private async signInToClaude() {
    const answer = await ask<null>({ cmd: "claude.login" });
    this.say(answer.ok ? `Sign in in ${SIGN_IN_WINDOW}, then Transcribe again.` : answer.error);
  }

  private async again() {
    const writeup = this.writeup;
    if (!writeup || this.redoing || transcribeAgain(writeup) !== "") return;
    this.redoing = writeup.id;
    // A long call takes minutes: said until it ends.
    this.say("Transcribing it again…", null);
    const answer = await ask<unknown>({ cmd: "meeting.transcribe", args: { id: writeup.id } });
    this.redoing = null;
    this.say(answer.ok ? "Transcribed again." : answer.error);
    // Another may be open by now.
    if (this.view.kind === "writeup" && this.view.id === writeup.id) await this.readWriteup(writeup.id);
  }

  /** Opens the naming sheet for a far-side speaker, with those invited offered as names. */
  private name(speaker: Speaker) {
    const writeup = this.writeup;
    if (!writeup || speaker.label === YOU || writeup.writing || writeup.status !== "done") return;
    const offered = writeup.invited.filter((name, index, all) => all.findIndex((other) => other.toLowerCase() === name.toLowerCase()) === index);
    this.naming = { speaker, offered, typed: speaker.name.startsWith("Speaker") ? "" : speaker.name, at: performance.now() };
    this.draw();
    this.root.querySelector<HTMLInputElement>(".naming input")?.focus();
  }

  private async saveName(name: string) {
    const naming = this.naming;
    const writeup = this.writeup;
    if (!naming || !writeup) return;
    const answer = await ask<WriteUp>({
      cmd: "meeting.name",
      args: { id: writeup.id, label: naming.speaker.label, name: name.trim() },
    });
    this.naming = null;
    // Out of the page, which is drawn anew under it.
    const sheet = this.root.querySelector<HTMLElement>(".sheet-back");
    if (sheet) {
      document.body.append(sheet);
      leave(sheet, () => sheet.remove());
    }
    if (!answer.ok) {
      this.say(answer.error);
      return this.draw();
    }
    this.writeup = answer.data;
    this.say(name.trim() ? `Named ${name.trim()}.` : "The name is taken off.");
    this.draw();
  }

  /** Ticks (`done`) or unticks the task at `index` of the write-up shown, saved in its file; put
   * back as it was when Utter refuses. */
  private async tick(id: string, index: number, done: boolean) {
    const task = this.writeup?.id === id ? this.writeup.tasks[index] : undefined;
    if (!task) return;
    task.done = done;
    markTask(this.root, this.writeup?.tasks ?? [], index);
    const answer = await ask<boolean>({ cmd: "meeting.tick", args: { id, index, text: task.text, done } });
    if (answer.ok) return;
    task.done = !done;
    this.say(answer.error);
  }

  private async copy(text: string, done: string) {
    try {
      await navigator.clipboard.writeText(text);
      this.say(done);
    } catch {
      const area = el("textarea", {});
      area.value = text;
      document.body.append(area);
      area.select();
      const copied = document.execCommand("copy");
      area.remove();
      this.say(copied ? done : "It could not be copied.");
    }
  }

  /** The app took the delete of the meeting `id`: off the list and the list shown, with Undo
   * until the app says it is over (`meeting-deleted`). */
  private deleted(id: string, title: string) {
    this.held = { id, title };
    this.closeRow(id);
    this.meetings = this.meetings.filter((meeting) => meeting.id !== id);
    if (this.writeup?.id === id) this.writeup = null;
    if (this.view.kind === "writeup" && this.view.id === id) this.showList();
    this.say(`“${orUntitled(title)}” goes to the ${TRASH_NAME}.`, null);
  }

  /** The row of the meeting `id`, on the list now, closes up where it is once it is deleted. */
  private closeRow(id: string) {
    this.closing = null;
    this.closed = null;
    const index = this.view.kind === "list" ? this.filtered().findIndex((meeting) => meeting.id === id) : -1;
    const row = this.root.querySelector<HTMLElement>(`#meeting-${index}`);
    if (!row) return;
    const tall = { row: row.offsetHeight, group: row.closest<HTMLElement>(".m-group")?.offsetHeight ?? 0 };
    const closing = { meeting: this.filtered()[index], index, at: performance.now(), tall };
    this.closing = closing;
    this.closed = { id, tall };
    window.setTimeout(() => {
      if (this.closing !== closing) return;
      this.closing = null;
      if (this.view.kind === "list") this.draw();
    }, MOVE_MS);
  }

  /** The time for Undo is over for the meeting `id`: it is in the Trash, or `problem` says what
   * stayed. One not moved is back on the list. */
  private deleteEnded(id: string, problem: string | null) {
    const held = this.held?.id === id ? this.held : null;
    if (held) this.held = null;
    if (problem) this.say(problem);
    else if (held) this.say(`“${orUntitled(held.title)}” is in the ${TRASH_NAME}.`);
    void this.askStatus(true);
  }

  /** Undo: the held meeting stays, back on the list. */
  private async keepHeld() {
    const held = this.held;
    if (!held) return;
    this.held = null;
    this.closing = null;
    if (this.closed?.id === held.id) this.opening = { ...this.closed, at: null };
    const answer = await ask<null>({ cmd: "meeting.delete_undo", args: { id: held.id } });
    this.say(answer.ok ? `Kept “${orUntitled(held.title)}”.` : answer.error);
    void this.askStatus(true);
  }

  /** Says `words` for `shownMs`, or until the next line when null. */
  /** Says `words` for something asked for from elsewhere (⌘K). */
  tell(words: string) {
    this.say(words);
  }

  private say(words: string, shownMs: number | null = SAID_MS) {
    this.said = words;
    this.saidAt = performance.now();
    window.clearTimeout(this.saidTimer);
    if (shownMs !== null) {
      this.saidTimer = window.setTimeout(() => {
        this.said = null;
        // A refusal it stood in front of shows again.
        if (this.refused) this.draw();
        else this.dropLine();
      }, shownMs);
    }
    this.draw();
  }

  /** Takes the line at the window's foot away. */
  private dropLine() {
    const line = this.root.querySelector<HTMLElement>(".said-line");
    if (line) leave(line, () => line.remove());
  }

  private saidLine(): Child {
    if (!this.said) return this.refusedLine();
    const undo = this.held ? el("button", { type: "button", class: "link-button" }, "Undo") : null;
    undo?.addEventListener("click", () => void this.keepHeld());
    return shownAt(el("p", { class: "said-line", role: "status" }, this.said, undo ? " " : null, undo), this.saidAt);
  }

  /** Why the recording asked for did not start, with the button that sees to it: up until that is
   * done, ✕ is pressed, or a meeting records. */
  private refusedLine(): Child {
    const refused = this.refused;
    if (!refused) return null;
    const act = (attributes: Record<string, string | undefined>, words: Child, press: () => void) => {
      const button = el("button", { type: "button", ...attributes }, words);
      button.addEventListener("click", press);
      return button;
    };
    const { fix } = refused;
    const line = el(
      "div",
      { class: "said-line refused", role: "alert" },
      el("p", {}, "The meeting did not start. ", el("span", {}, refused.why)),
      fix === "allowMicrophone" ? act({ class: "btn main small" }, "Allow it", () => void this.microphoneOn(true)) : null,
      fix === "tryAgain" ? act({ class: "btn main small" }, "Try again", () => void this.record()) : null,
      act({ class: "close", "aria-label": "Close", ...tip("Close") }, icon([CROSS]), () => this.unrefuse()),
    );
    return shownAt(line, this.refusedAt);
  }

  private unrefuse() {
    this.refused = null;
    if (!this.said) this.dropLine();
  }

  /** Asks whether the microphone is on for Utter now, which takes its refusal down; with `open`,
   * the OS's page to turn it on opens when it is not. */
  private async microphoneOn(open: boolean) {
    const answer = await ask<Check[]>({ cmd: "doctor", args: { open, only: "microphone access" } });
    if (!answer.ok) return this.say(answer.error);
    const on = answer.data.find((check) => check.name === "microphone access")?.ok;
    if (on && this.refused?.fix === "allowMicrophone") this.unrefuse();
  }

  // The page is drawn anew on every change: the keys stay on the control they were on.
  private draw() {
    this.keepPlace();
    keepFocus(() => {
      if (this.view.kind === "live" && this.live) this.drawLive(this.live);
      else if (this.view.kind === "writeup") this.drawWriteup();
      else this.drawList();
      this.drawCrumb();
    });
    this.arriveIn();
  }

  /** Notes how far the list on screen is scrolled, before it is drawn anew or left. */
  private keepPlace() {
    const home = this.root.querySelector(".home");
    if (home && home.clientHeight > 0) this.listTop = home.scrollTop;
  }

  /** A call opened comes in from the right, the list back from the left, and a call's write-up
   * in place of its live page. */
  private arriveIn() {
    const view = this.view.kind === "writeup" ? `writeup ${this.view.id}` : this.view.kind;
    const before = this.drawnView;
    this.drawnView = view;
    if (view === before || !this.root.isConnected) return;
    arrive(this.root, view === "list" ? "left" : before === "list" ? "right" : "up");
  }

  /** The top bar's path after the tabs, never the page itself (its header names it), and never
   * "Meetings", which the tab beside it says and goes back to: nothing on the list or on a
   * write-up with no folder; "/ BlueFern" on a write-up filed there, which opens that folder's
   * list. */
  private drawCrumb() {
    const slash = () => el("span", { class: "crumb-back", "aria-hidden": "true" }, "/");
    const folder = this.view.kind === "writeup" ? this.folderOf(this.writeup?.folder ?? null) : null;
    if (folder === null) return fill(this.crumb);
    const name = this.folders.find((found) => found.id === folder)?.name ?? "";
    const filed = el("button", { type: "button", class: "link-button" }, name);
    filed.addEventListener("click", () => this.chooseFolder(folder));
    fill(this.crumb, slash(), filed);
  }

  /** The meetings the list shows: all, or the folder picked's. */
  private inView(): MeetingRow[] {
    return inFolder(this.meetings, this.chosenFolder);
  }

  /** `id` when a folder has it, else `null`: a folder deleted by hand in its file is none. */
  private folderOf(id: string | null): string | null {
    return id !== null && this.folders.some((folder) => folder.id === id) ? id : null;
  }

  /** ⌘[ and ⌘←: from a write-up, or the call recording, to Meetings home, as its top bar's
   * "Meetings" does; whether it went. On the list, or with a sheet over the page, it does
   * nothing. */
  backHome(): boolean {
    if (this.view.kind === "list" || this.naming || deleting() || filing()) return false;
    this.chooseFolder(null);
    return true;
  }

  /** Shows the folder `id`'s meetings, or all of them for `null`, on the list. */
  chooseFolder(id: string | null) {
    this.chosenFolder = id;
    this.at = 0;
    this.keyed = false;
    this.showList();
  }

  /** Reads the folders: the header's tabs, and the page when it names one. A folder picked that
   * is gone leaves all the meetings shown. */
  async readFolders() {
    const answer = await ask<Folder[]>({ cmd: "folders.list" });
    if (!answer.ok) return;
    const before = JSON.stringify(this.folders);
    this.folders = answer.data;
    if (this.chosenFolder !== null && !this.folders.some((folder) => folder.id === this.chosenFolder)) {
      this.chosenFolder = null;
    }
    if (JSON.stringify(this.folders) === before) return;
    if (this.view.kind !== "live") this.draw();
  }

  /** Files the meeting shown as the Folder menu or the series tick asks, then reads it again. */
  private async file(folder: string | null, series: boolean | null) {
    const writeup = this.writeup;
    if (!writeup) return;
    const answer = await fileMeeting(writeup.id, folder, series);
    this.say(answer.ok ? answer.data : answer.error);
    await this.readFolders();
    await this.readWriteup(writeup.id);
  }

  /** The Folder row's menu: a folder picked keeps the series tick with the meeting. */
  private openFolderMenu(anchor: HTMLElement, current: string | null, ticked: boolean) {
    folderMenu(
      anchor,
      this.folders,
      current,
      // A ticked series goes along to the folder picked, or into no folder with the meeting.
      (folder) => void this.file(folder?.name ?? "", ticked ? folder !== null : null),
      () => this.manageFolders(),
    );
  }

  /** Opens the folders dialog, to make, rename or delete them; then reads them again. */
  private manageFolders() {
    manageFolders(this.folders, async (said) => {
      this.say(said);
      await this.readFolders();
      void this.askStatus(true);
      if (this.writeup) await this.readWriteup(this.writeup.id);
      return this.folders;
    });
  }

  /** Before a call: the meetings under their weeks, the page's one column. */
  private drawList() {
    const live = this.live;
    const recordingNow = live && live.phase === "recording" ? live : null;
    const top = this.top();
    this.topShown = this.topSign();
    fill(
      this.root,
      el(
        "div",
        { class: "home" },
        top ? meetingsTop(top, recordingNow ? this.backToLive() : this.recordCall()) : null,
        el(
          "section",
          { class: "home-list" },
          // What the page is, said only while there are few meetings to show it.
          pageHead(
            "Meetings",
            this.chosenFolder === null && this.meetings.length < 3 ? "Calls Utter recorded, written up with who said what." : null,
            this.folderTabs(),
            // Record is at the top once there is one.
            recordingNow || top ? null : this.recordButton(),
          ),
          this.problem ? el("p", { class: "said problem", role: "alert" }, this.problem) : null,
          recordingNow && !top
            ? el(
                "button",
                { type: "button", class: "back-to-live" },
                el("span", { class: "rec" }, "● "),
                `${orUntitled(recordingNow.title)} is recording · back to it`,
              )
            : null,
          this.inView().length > 0 ? this.filter : null,
          this.meetingRows(),
          this.saidLine(),
        ),
      ),
    );
    const home = this.root.querySelector<HTMLElement>(".home");
    if (home) home.scrollTop = this.listTop;
    this.root.querySelector(".back-to-live")?.addEventListener("click", () => {
      this.goLive();
      this.draw();
    });
    // The pointer takes over from the keys: the selection stops showing.
    this.root.querySelector(".meetings")?.addEventListener("mousemove", () => {
      if (!this.keyed) return;
      this.keyed = false;
      this.root.querySelector(".meetings [aria-selected='true']")?.setAttribute("aria-selected", "false");
    });
  }

  /** The meetings under This week, Last week, Earlier in the month, then their months, as the
   * filter leaves them: each its title over its gist; its day over its time, app
   * and length; and a … for its menu, on hover. The list takes the focus: the arrow keys (or j and
   * k) move through it and Enter opens one. */
  private meetingRows(): HTMLElement {
    const groups: { label: string; rows: HTMLElement[] }[] = [];
    const closing = this.closing;
    /** The row closing or opening, if one is. */
    let moving: { row: HTMLElement; group: number; how: "closing" | "opening"; at: number; tall: Tall } | null = null;
    const shown = this.filtered().map((meeting, index) => ({ meeting, index }));
    // The one just deleted is no row to pick any more, only seen to close.
    if (closing) shown.splice(closing.index, 0, { meeting: closing.meeting, index: -1 });
    shown.forEach(({ meeting, index }) => {
      const label = weekGroup(meeting.startedMs);
      if (groups[groups.length - 1]?.label !== label) groups.push({ label, rows: [] });
      // Always a line, empty without a gist, so every row is two lines.
      const failed = meeting.status === "failed";
      const gist = failed ? "Not transcribed. Open it to see why and try again." : meeting.status === "transcribing" ? "Writing up…" : (meeting.gist ?? "");
      const menu = el("button", { type: "button", class: "row-more", tabindex: "-1", "aria-label": `More for ${orUntitled(meeting.title)}`, ...tip("More"), "aria-haspopup": "menu" }, icon([MORE]));
      const made = el(
        "div",
        index < 0
          ? { class: "row", "aria-hidden": "true" }
          : { class: "row", role: "option", id: `meeting-${index}`, "aria-selected": this.keyed && index === this.at ? "true" : "false" },
        el(
          "span",
          { class: "m-what" },
          el(
            "span",
            { class: "m-line" },
            el("span", { class: "m-title" }, meeting.status === "recording" ? el("span", { class: "rec" }, "● ") : null, orUntitled(meeting.title)),
          ),
          el("span", { class: failed ? "m-gist problem" : "m-gist" }, gist),
        ),
        // The … before the time, so the times end at the page's edge as the header's buttons do.
        menu,
        el("span", { class: "m-end" }, el("span", { class: "m-when" }, rowDay(meeting.startedMs, label)), el("span", { class: "m-via" }, rowLine(meeting))),
      );
      made.addEventListener("click", () => {
        this.at = index;
        void this.open(meeting.id);
      });
      const toDelete = { id: meeting.id, title: meeting.title, busy: busyWith(meeting.status, false) };
      made.addEventListener("contextmenu", (event) => deleteMenu(event, toDelete, () => this.deleted(meeting.id, meeting.title), (why) => this.say(why)));
      menu.addEventListener("click", (event) => {
        event.stopPropagation();
        deleteMenu(event, toDelete, () => this.deleted(meeting.id, meeting.title), (why) => this.say(why), menu);
      });
      groups[groups.length - 1].rows.push(made);
      if (index < 0 && closing) moving = { row: made, group: groups.length - 1, how: "closing", at: closing.at, tall: closing.tall };
      else if (this.opening?.id === meeting.id) {
        const at = (this.opening.at ??= performance.now());
        if (performance.now() - at < MOVE_MS) moving = { row: made, group: groups.length - 1, how: "opening", at, tall: this.opening.tall };
        else this.opening = null;
      }
    });
    const empty = this.filter.value.trim()
      ? "No meetings match."
      : this.chosenFolder
        ? "No meetings in this folder."
        : this.listed
          ? "No meetings yet. Utter offers to record one when a call takes the microphone."
          : "Reading your meetings…";
    const list = el(
      "div",
      {
        class: "meetings",
        role: "listbox",
        "aria-label": "Meetings",
        tabindex: groups.length > 0 ? "0" : undefined,
        "aria-activedescendant": this.keyed && groups.length > 0 ? `meeting-${this.at}` : undefined,
        "aria-keyshortcuts": "ArrowUp ArrowDown Enter",
      },
      ...(groups.length > 0
        ? groups.map((group, at) => {
            const made = el(
              "div",
              { class: "m-group", role: "group", "aria-labelledby": `m-group-${at}` },
              el("div", { class: "m-group-label", id: `m-group-${at}` }, group.label),
              ...group.rows,
            );
            if (moving?.group === at) moveRow(moving, made);
            return made;
          })
        : [
            // A list that could not be read is not an empty one: the problem over it says so.
            this.problem && this.meetings.length === 0 ? null : el("p", { class: "home-empty" }, empty),
          ]),
    );
    // The keyboard takes the list on focus: the selection shows, and the keys are said under it.
    // Only focus from the keys: a click focuses the list too, and drawing it again then would
    // swap the row under the pointer before its click lands.
    list.addEventListener("focus", () => {
      if (!this.keyed && list.matches(":focus-visible")) this.select(this.at);
    });
    // The selected row's menu from the keys: the menu key, Shift-F10, or Delete.
    list.addEventListener("keydown", (event) => {
      const menuKey = event.key === "ContextMenu" || (event.key === "F10" && event.shiftKey) || event.key === "Delete" || event.key === "Backspace";
      if (!menuKey || !this.keyed) return;
      const row = list.querySelector<HTMLElement>(`#meeting-${this.at} .row-more`);
      if (!row) return;
      event.preventDefault();
      event.stopPropagation();
      row.click();
    });
    return el("div", { class: "meetings-wrap" }, list, this.keyed && groups.length > 0 ? el("p", { class: "keys-hint" }, "↑ ↓ to move · Enter to open · Delete for its menu · F1 for every key") : null);
  }

  /** The meetings the list shows: the folder's, or all, that match the filter. */
  private filtered(): MeetingRow[] {
    const filter = this.filter.value;
    return this.inView().filter((meeting) => matchesFilter(meeting, filter));
  }

  /** The page of the meeting recording (`live-page.ts`), or of one stopped, until its write-up
   * opens. */
  private drawLive(live: Live) {
    drawLivePage(this.root, live, {
      seconds: this.clock(),
      question: this.question,
      note: this.note,
      answer: this.liveAnswer(live),
      dayNote: this.meetingDayNote(liveDay(live)),
      said: this.saidLine(),
      words: this.words,
      stop: () => void this.stop(),
    });
    this.drawMeters();
  }

  /** The question asked about the call and its answer, once there is one; none after the call. */
  private liveAnswer(live: Live): Child {
    const asked = live.phase === "recording" && this.asked?.id === live.id ? this.asked : null;
    if (!asked) return null;
    const clear = el("button", { type: "button", class: "link-button", "aria-label": "Clear the answer" }, "\u00d7");
    clear.addEventListener("click", () => this.clearAnswer());
    return el(
      "div",
      { class: "live-answer", "aria-live": "polite" },
      el("div", { class: "live-answer-q" }, el("span", {}, asked.question), clear),
      asked.problem
        ? el("p", { class: "problem" }, asked.problem)
        : el("p", { class: asked.answer === null ? "dim" : undefined }, asked.answer ?? "Thinking\u2026"),
    );
  }

  private drawClock() {
    const clock = this.root.querySelector(".live-clock");
    if (clock) clock.textContent = timestamp(this.clock());
  }

  private drawMeters() {
    const meters = this.root.querySelector(".meters");
    const live = this.live;
    if (!meters || !live || live.phase !== "recording") {
      if (meters) fill(meters);
      return;
    }
    const bars = (levels: number[], side: string) =>
      el(
        "span",
        { class: `meter ${side}`, role: "img", "aria-label": `${side === "you" ? "Your" : "The other side's"} level` },
        el("span", { class: "meter-label" }, side === "you" ? "You" : "Them"),
        ...Array.from({ length: METER }, (_, i) => {
          const level = levels[i - (METER - levels.length)] ?? 0;
          const bar = el("i");
          bar.style.height = `${3 + Math.round(level * 13)}px`;
          return bar;
        }),
      );
    fill(meters, bars(live.you, "you"), bars(live.them, "them"));
  }

  /** A meeting written up (writeup-page.ts), with the folder's button, the day's note and the
   * naming sheet drawn here. */
  private drawWriteup() {
    const writeup = this.writeup;
    if (!writeup) {
      fill(this.root, el("div", { class: "writeup-page" }, el("p", { class: this.writeupProblem ? "writeup-wait problem" : "writeup-wait dim" }, this.writeupProblem ?? "Reading the write-up…")));
      return;
    }
    const summary = summaryText(writeup);
    drawWriteupPage(
      this.root,
      writeup,
      {
        tab: this.tab ?? "summary",
        filled: this.filled,
        playable: this.player.ready(),
        play: this.player.button,
        player: this.player.root,
        folder: this.folderPick(writeup),
        dayNote: this.meetingDayNote(dayKey(writeup.started_ms)),
        stoodIn: this.stoodInLine(writeup),
        said: this.saidLine(),
        summary,
        pickTab: (tab) => this.pickTab(tab),
        swapNotes: () => {
          this.filled = !this.filled;
          this.draw();
        },
        copySummary: () => void this.copy(summary, "The summary is copied."),
        again: () => void this.again(),
        redoing: this.redoing !== null,
        more: (event, button) =>
          deleteMenu(event, { id: writeup.id, title: writeup.title, busy: busyWith(writeup.status, !!writeup.writing) }, () => this.deleted(writeup.id, writeup.title), (why) => this.say(why), button),
        tick: (index, done) => void this.tick(writeup.id, index, done),
        name: (speaker) => this.name(speaker),
        playFrom: (seconds) => this.player.playFrom(seconds),
      },
      this.namingSheet(),
    );
    this.markTurn();
  }

  /** The write-up's folder as a button that files it, and whether later meetings of its calendar
   * series follow it there. */
  private folderPick(writeup: WriteUp): Child[] {
    const filedIn = this.folderOf(writeup.folder);
    const folder = this.folders.find((found) => found.id === filedIn) ?? null;
    const ticked = !!(folder && writeup.calendar_series && folder.series.includes(writeup.calendar_series));
    const pick = el("button", { type: "button", class: "folder-pick", "aria-haspopup": "menu" }, icon([FOLDER]), folder?.name ?? "No folder", icon([CHEVRON]));
    pick.addEventListener("click", () => this.openFolderMenu(pick, filedIn, ticked));
    if (!folder || !writeup.calendar_series) return [pick];
    const box = el("input", { type: "checkbox" });
    box.checked = ticked;
    box.addEventListener("change", () => void this.file(null, box.checked));
    return [pick, el("label", { class: "folder-series" }, box, "Also future meetings in this series")];
  }

  /** Opens a tab of the write-up at its top, and keeps it picked until another meeting opens. */
  private pickTab(tab: MeetingTab) {
    if (tab === (this.tab ?? "summary")) return;
    this.tab = tab;
    this.draw();
    this.root.querySelector(".writeup-scroll")?.scrollTo({ top: 0 });
  }

  /** Across from the title, what the list shows: All or one folder, each a tab, and a pencil that
   * opens Manage folders. Nothing before the first folder, which is made by filing a meeting. */
  private folderTabs(): HTMLElement | null {
    if (this.folders.length === 0) return null;
    const tab = (id: string | null, name: string, count: number) => {
      const on = id === this.chosenFolder;
      const made = el("button", { type: "button", class: "folder-tab", "aria-pressed": on ? "true" : "false", ...tipMore(`${name}: ${count} ${count === 1 ? "meeting" : "meetings"}`) }, name);
      made.addEventListener("click", () => {
        if (on) return;
        // The tabs stay under the pointer, however far down the page was.
        const from = this.root.querySelector(".home")?.scrollTop ?? 0;
        this.chooseFolder(id);
        const home = this.root.querySelector(".home");
        if (home) home.scrollTop = from;
      });
      return made;
    };
    const manage = el("button", { type: "button", class: "folder-manage", "aria-label": "Manage folders", ...tip("Manage folders") }, icon([PENCIL]));
    manage.addEventListener("click", () => this.manageFolders());
    return el(
      "div",
      { class: "folder-tabs", role: "group", "aria-label": "Show" },
      tab(null, "All", this.meetings.length),
      ...this.folders.map((folder) => tab(folder.id, folder.name, folder.meetings)),
      manage,
    );
  }

  /** The top's button: Record, or back to the call while one records. */
  private recordCall(): HTMLButtonElement {
    const made = el("button", { type: "button", ...tip("Record a meeting", "Ctrl+R") }, el("i", { "aria-hidden": "true" }), "Record a call");
    made.disabled = this.starting;
    made.addEventListener("click", () => void this.record());
    return made;
  }

  private backToLive(): HTMLButtonElement {
    const made = el("button", { type: "button" }, "Back to the call");
    made.addEventListener("click", () => {
      this.goLive();
      this.draw();
    });
    return made;
  }

  private recordButton(): HTMLButtonElement {
    const made = headButton(RECORD_DOT, "Record", () => void this.record());
    setTip(made, "Record a meeting", "Ctrl+R");
    made.disabled = this.starting;
    return made;
  }

  /** Marks the transcript's turn being said where the recording was heard last. */
  private markTurn() {
    const rows = turnRows(this.root);
    markHeard(rows, this.heardAt === null ? -1 : turnAt(rows.map((row) => Number(row.dataset.at)), this.heardAt));
  }

  /** The sheet that names a far-side speaker: a field, and the names offered under it. */
  private namingSheet(): Child {
    const naming = this.naming;
    if (!naming) return null;
    const field = el("input", { type: "text", "aria-label": "Their name", value: naming.typed, spellcheck: "false" });
    // Kept across a redraw of the page under it.
    field.addEventListener("input", () => (naming.typed = field.value));
    const close = () => {
      this.naming = null;
      leave(back, () => back.remove());
    };
    const form = el(
      "form",
      { class: "sheet naming", role: "dialog", "aria-modal": "true", "aria-label": `Name ${naming.speaker.name}` },
      el("header", { class: "sheet-head" }, el("strong", {}, `Name ${naming.speaker.name}`), el("span", { class: "dim" }, "esc closes")),
      el("p", { class: "dim sm" }, `Give ${naming.speaker.name} a name, or empty the field to take the name off.`),
      el("label", { class: "find" }, el("span", { class: "dim" }, "›"), field),
      ...naming.offered.map((name) => {
        const offered = el("button", { type: "button", class: "offered" }, name);
        offered.addEventListener("click", () => void this.saveName(name));
        return offered;
      }),
      el("div", { class: "form-buttons" }, el("button", { type: "submit", class: "btn main" }, "Name them"), keyed("Cancel", "esc", close)),
    );
    form.addEventListener("submit", (event) => {
      event.preventDefault();
      void this.saveName(field.value);
    });
    form.addEventListener("keydown", (event) => {
      // The page's keys stay off while it is open: a digit on its buttons opened another page.
      event.stopPropagation();
      if (event.key === "Escape") {
        event.preventDefault();
        close();
      } else keepTab(event, form);
    });
    const back = shownAt(el("div", { class: "sheet-back" }, form), naming.at);
    back.addEventListener("click", (event) => {
      if (event.target === back) close();
    });
    return back;
  }
}

/** How tall a row and its week's group are, to close or open either. */
type Tall = { row: number; group: number };

/** Closes or opens a row: with its week's label, when it is the only one there. */
function moveRow({ row, how, at, tall }: { row: HTMLElement; how: "closing" | "opening"; at: number; tall: Tall }, group: HTMLElement) {
  const alone = group.querySelectorAll(".row").length === 1;
  const part = shownAt(alone ? group : row, at);
  part.classList.add(how);
  part.style.setProperty("--tall", `${alone ? tall.group : tall.row}px`);
}

/** Local midnight of the day `key` (`YYYY-MM-DD`). */
function keyMs(key: string): number {
  const [year, month, day] = key.split("-").map(Number);
  return new Date(year, month - 1, day).getTime();
}

/** A button in the write-up's header, its icon before its words. */
const RECORD_DOT = "M12 8a4 4 0 1 0 0 8a4 4 0 1 0 0-8z";

function headButton(path: string | null, label: string, act: () => void): HTMLButtonElement {
  const made = el("button", { type: "button", class: "btn" }, path ? icon([path]) : null, label);
  made.addEventListener("click", act);
  return made;
}

/** The day a live meeting began on (`YYYY-MM-DD`), for its day's note. */
function liveDay(live: Live): string {
  return dayKey(live.toldAt - live.seconds * 1000);
}
