/**
 * The Dictation page: at its top the words dictated today and this week with two papers
 * (`history-top.ts`), then the newest dictations by day, searched as you type, and the one
 * selected beside them: when and where, Play, Copy and Clean again, its words once, and a line
 * that opens on what cleanup fixed and how it was made. Clean Again runs cleanup and the
 * dictionary again over the words as heard. It asks again every two seconds while shown, so new
 * dictations come in at the top.
 */
import { convertFileSrc } from "@tauri-apps/api/core";
import type {
  DictationDetail_Serialize as DictationDetail,
  HistoryEntry_Serialize as HistoryEntry,
  HistoryText,
  InsightsInfo_Serialize as InsightsInfo,
  Recording_Serialize as Recording,
} from "../bindings";
import { ask } from "./ask";
import { WAIT_MS } from "./controls";
import {
  byDay,
  days,
  flat,
  foldLine,
  keepSelected,
  made,
  same,
  spoken,
  when,
  dayName,
} from "./dictations";
import { el, fill, icon, keepFocus, type Child } from "./el";
import { setTip, tip } from "./tip";
import { dictationTop } from "./history-stats";
import { historyTop } from "./history-top";
import { holdKeyName } from "./key-label";
import type { Key, Page } from "./page";
import { appMark } from "./app-icon";
import { leave, shownAt } from "./motion";

/** How often the top asks again while the page is shown. */
const STATS_MS = 15_000;

/** How many dictations the list holds. */
const COUNT = 200;

/** How often the list is asked for again while the page is shown. */
const RELIST_MS = 2000;

/** How long a search waits for the next letter before asking. */
const TYPING_MS = 200;

/** Words past this many letters are drawn in reading type, not the large one. */
const LONG = 240;

/** How long "Copied." stays. */
const SAID_MS = 2500;
/** How long Clean Again's Undo stays. */
const UNDO_MS = 8000;

/** A row's element id, for the list's active descendant. */
function rowId(id: string): string {
  return `dictation-${id}`;
}

/** Icons: search, play and stop (filled), copy, the fold's chevron, clean again. */
const SEARCH = "M11 4a7 7 0 1 0 0 14a7 7 0 1 0 0-14zM20 20l-4-4";
const PLAY = "M7 4.5v15l12.5-7.5z";
const STOP = "M6.5 6.5h11v11h-11z";
const COPY = "M9 9h11v11H9zM5 15H4V4h11v1";
const FOLD = "M9 6l6 6-6 6";
const AGAIN = "M20 12a8 8 0 1 1-2.3-5.7M20 4v4h-4";

/** An icon drawn filled. */
function solid(path: string): SVGSVGElement {
  const made = icon([path]);
  made.setAttribute("fill", "currentColor");
  made.setAttribute("stroke", "none");
  return made;
}

export class HistoryPage implements Page {
  readonly title = "Dictation";
  readonly root = el("div", { class: "history" });
  readonly keys: Key[] = [
    ["↑ ↓", "move"],
    ["page up, page down", "move ten"],
    ["home, end", "the newest, the oldest listed"],
    ["p", "play its recording; p again stops"],
    ["c", "copy its words"],
    ["a", "clean it again with today's words"],
    ["/", "search; esc clears it"],
  ];

  private rows: HistoryEntry[] = [];
  private at = -1;
  private query = "";
  /** What `history.show` answered for the dictation selected. */
  private whole: DictationDetail | null = null;
  private problem: string | null = null;
  private said: string | null = null;
  private saidTimer = 0;
  private saidAt = 0;
  /** The hold key's name, for the empty list's line. */
  private holdKey: string | null = null;
  /** The row whose Clean Again can be undone while its note shows. */
  private undoable: string | null = null;
  private listed = false;
  private timer = 0;
  private statsTimer = 0;
  /** The page's top, and what `stats` last answered for it. */
  private readonly top = el("section", { class: "day", "aria-label": "Your dictation" });
  private insights: InsightsInfo | null = null;
  private typingTimer = 0;
  /** Draws the wait for a dictation slow to open. */
  private waitTimer = 0;
  private asking = false;
  /** The rows Clean Again was asked for and has not answered. */
  private readonly cleaning = new Set<string>();
  /** The row whose recording is playing, and its player. */
  private playing: { id: string; audio: HTMLAudioElement } | null = null;

  private readonly search = el("input", {
    type: "search",
    class: "search",
    placeholder: "Search dictations",
    "aria-label": "Search dictations",
    spellcheck: "false",
  });
  private readonly list = el("div", { class: "rows", role: "listbox", "aria-label": "Dictations" });
  private readonly detail = el("section", { class: "pane detail" });
  /** Why the selected dictation could not be read whole, by its id. */
  private showFailed: { id: string; why: string } | null = null;
  /** Whether what cleanup did is open: it stays so from one dictation to the next. */
  private unfolded = false;

  constructor() {
    this.search.addEventListener("input", () => {
      window.clearTimeout(this.typingTimer);
      this.typingTimer = window.setTimeout(() => void this.find(this.search.value.trim()), TYPING_MS);
    });
    this.search.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        this.search.value = "";
        this.search.blur();
        void this.find("");
      } else if (event.key === "ArrowDown" || event.key === "Enter") {
        event.preventDefault();
        this.search.blur();
        this.list.focus();
      }
    });
    this.list.tabIndex = 0;
    fill(
      this.root,
      this.top,
      el(
        "div",
        { class: "history-split" },
        el(
          "section",
          { class: "pane listed" },
          el("label", { class: "side-search page-find" }, icon([SEARCH]), this.search),
          this.list,
        ),
        this.detail,
      ),
    );
    this.draw();
    this.drawTop();
    void holdKeyName().then((name) => {
      this.holdKey = name;
      if (this.rows.length === 0) this.drawList();
      this.drawTop();
    });
  }

  /** Whether the page is shown, so the window coming forward asks again. */
  private visible = false;

  shown() {
    this.visible = true;
    void this.relist();
    window.clearInterval(this.timer);
    this.timer = window.setInterval(() => {
      if (document.visibilityState === "visible") void this.relist();
    }, RELIST_MS);
    void this.readStats();
    window.clearInterval(this.statsTimer);
    this.statsTimer = window.setInterval(() => {
      if (document.visibilityState === "visible") void this.readStats();
    }, STATS_MS);
  }

  hidden() {
    this.visible = false;
    window.clearInterval(this.timer);
    window.clearInterval(this.statsTimer);
    this.stop();
  }

  focused() {
    if (!this.visible) return;
    void this.relist();
    void this.readStats();
  }

  /** Asks for the top's figures, then draws it. */
  private async readStats() {
    const answer = await ask<InsightsInfo>({ cmd: "stats" });
    this.insights = answer.ok ? answer.data : null;
    this.drawTop();
  }

  private drawTop() {
    fill(this.top, ...historyTop(dictationTop(this.insights, this.holdKey)));
    this.showList();
  }

  /** With nothing ever dictated the top is the whole page: the list and its search are left out,
   * unless the list has something to say (a dictation that failed, a problem). */
  private showList() {
    this.root.classList.toggle("nothing", this.insights?.empty === true && this.listed && this.rows.length === 0 && !this.query && !this.problem);
  }

  key(event: KeyboardEvent): boolean {
    const plain = !event.metaKey && !event.ctrlKey && !event.altKey;
    if ((event.metaKey || event.ctrlKey) && !event.shiftKey && event.key === "z" && this.undoable) {
      void this.undoCleanAgain();
      return true;
    }
    switch (event.key) {
      case "ArrowDown":
        this.select(this.at + 1);
        return true;
      case "ArrowUp":
        this.select(this.at - 1);
        return true;
      case "PageDown":
        this.select(this.at + 10);
        return true;
      case "PageUp":
        this.select(this.at - 10);
        return true;
      case "Home":
        this.select(0);
        return true;
      case "End":
        this.select(this.rows.length - 1);
        return true;
    }
    if (!plain) return false;
    switch (event.key) {
      case "j":
        this.select(this.at + 1);
        return true;
      case "k":
        this.select(this.at - 1);
        return true;
      case "p":
        void this.play();
        return true;
      case "c":
        void this.copy();
        return true;
      case "a": {
        // The key says why it can't, as the button's tooltip does.
        const row = this.selected();
        if (row && !row.canCleanAgain && !this.cleaning.has(row.id)) this.say("Only a dictation with words heard can be cleaned again.");
        else void this.cleanAgain();
        return true;
      }
      case "/":
        this.search.focus();
        this.search.select();
        return true;
    }
    return false;
  }

  private undoButton(): HTMLElement {
    const mod = navigator.userAgent.includes("Mac") ? "⌘" : "Ctrl+";
    const button = el("button", { type: "button", class: "link-button", ...tip("Undo", `${mod}Z`) }, "Undo");
    button.addEventListener("click", () => void this.undoCleanAgain());
    return button;
  }

  private selected(): HistoryEntry | undefined {
    return this.rows[this.at];
  }

  /** Asks for the dictations again with the search as it is. */
  private async relist() {
    if (this.asking) return;
    this.asking = true;
    const query = this.query;
    const answer = await ask<HistoryEntry[]>({ cmd: "history.list", args: { query, limit: COUNT } });
    this.asking = false;
    // A search typed since asks for itself.
    if (query !== this.query) return;
    if (!answer.ok) {
      this.problem = answer.error;
      this.draw();
      return;
    }
    const before = this.selected()?.id;
    const changed = !this.listed || this.problem !== null || !same(this.rows, answer.data);
    this.problem = null;
    this.listed = true;
    if (!changed) return;
    this.at = keepSelected(this.rows, this.at, answer.data);
    this.rows = answer.data;
    this.draw();
    if (this.selected()?.id !== before) void this.showSelected();
    else void this.showSelected(false);
  }

  /** Searched for `query` (⌘K's words), on the dictation `id`. */
  async showFound(query: string, id: string) {
    window.clearTimeout(this.typingTimer);
    this.search.value = query;
    this.query = query;
    this.asking = false;
    await this.relist();
    const at = this.rows.findIndex((row) => row.id === id);
    if (at >= 0) this.select(at);
  }

  /** Searches; an empty search lists them all. */
  private async find(query: string) {
    if (query === this.query) return;
    this.query = query;
    this.at = 0;
    this.asking = false;
    await this.relist();
  }

  private select(index: number) {
    if (this.rows.length === 0) return;
    const at = Math.max(0, Math.min(this.rows.length - 1, index));
    if (at === this.at) return;
    this.at = at;
    // What was said of the one before, unless it offers Undo.
    if (!this.undoable) this.said = null;
    this.drawList();
    this.list.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: "nearest" });
    // In a narrow window the words are under the list: their buttons come up clear of the message
    // at the window's foot.
    void this.showSelected().then(() => this.detail.querySelector(".about")?.scrollIntoView({ block: "nearest" }));
  }

  /** Asks for the selected dictation whole; `reset` drops what was shown of another first. */
  private async showSelected(reset = true) {
    const row = this.selected();
    window.clearTimeout(this.waitTimer);
    if (!row) {
      this.whole = null;
      this.drawDetail();
      return;
    }
    if (reset && this.whole?.entry.id !== row.id) {
      this.whole = null;
      // The one before stays until the answer, unless it is slow to come.
      this.waitTimer = window.setTimeout(() => this.drawDetail(), WAIT_MS);
    }
    const answer = await ask<DictationDetail>({ cmd: "history.show", args: { id: row.id } });
    // Another row was selected meanwhile.
    if (this.selected()?.id !== row.id) return;
    window.clearTimeout(this.waitTimer);
    if (answer.ok) {
      this.whole = answer.data;
      this.showFailed = null;
    } else this.showFailed = { id: row.id, why: answer.error };
    this.drawDetail();
  }

  /** Plays the selected dictation's recording; pressed again on the one playing, stops it. */
  private async play() {
    const row = this.selected();
    if (!row) return;
    if (this.playing?.id === row.id) {
      this.stop();
      return;
    }
    this.stop();
    let path = this.whole?.entry.id === row.id ? this.whole.recording : undefined;
    if (path === undefined) {
      const answer = await ask<Recording>({ cmd: "history.audio", args: { id: row.id } });
      if (!answer.ok) return this.say(answer.error);
      path = answer.data.path;
    }
    if (!path) return this.say("No recording was kept for this dictation.");
    const audio = new Audio(convertFileSrc(path));
    const playing = { id: row.id, audio };
    this.playing = playing;
    audio.addEventListener("ended", () => {
      if (this.playing === playing) this.stop();
    });
    this.draw();
    try {
      await audio.play();
    } catch {
      // Stopped before it began, which is no failure.
      if (this.playing !== playing) return;
      this.stop();
      this.say("The recording did not play. Its file may be missing or damaged.");
    }
  }

  private stop() {
    if (!this.playing) return;
    this.playing.audio.pause();
    this.playing = null;
    this.draw();
  }

  /** Puts the selected dictation's words on the clipboard, as `utter history copy` does. */
  private async copy() {
    const row = this.selected();
    if (!row) return;
    const answer = await ask<HistoryText>({ cmd: "history.copy", args: { id: row.id } });
    this.say(answer.ok ? "Copied." : answer.error);
  }

  /** Cleans the selected dictation again, as `utter history clean-again` does. */
  private async cleanAgain() {
    const row = this.selected();
    if (!row || !row.canCleanAgain || this.cleaning.has(row.id)) return;
    this.cleaning.add(row.id);
    this.drawDetail();
    const answer = await ask({ cmd: "history.clean_again", args: { id: row.id } });
    this.cleaning.delete(row.id);
    if (!answer.ok) this.say(answer.error);
    else if (this.selected()?.id === row.id) this.say("Cleaned again.", row.id);
    await this.relist();
    if (this.selected()?.id === row.id) void this.showSelected(false);
  }

  /** Puts the row back as it was before its Clean Again. */
  private async undoCleanAgain() {
    const id = this.undoable;
    if (!id) return;
    this.undoable = null;
    const answer = await ask({ cmd: "history.undo_clean_again", args: { id } });
    this.say(answer.ok ? "Put back as it was." : answer.error);
    await this.relist();
    if (this.selected()?.id === id) void this.showSelected(false);
  }

  /** Shows `words` in the note for a while; with `undo`, an Undo for that row's Clean Again. */
  private say(words: string, undo: string | null = null) {
    this.said = words;
    this.saidAt = performance.now();
    this.undoable = undo;
    window.clearTimeout(this.saidTimer);
    this.saidTimer = window.setTimeout(() => {
      this.said = null;
      this.undoable = null;
      const line = this.detail.querySelector<HTMLElement>(".said-line");
      if (line) leave(line, () => line.remove());
    }, undo ? UNDO_MS : SAID_MS);
    this.drawDetail();
  }

  // Both halves are drawn anew: the keys stay on the control they were on.
  private draw() {
    keepFocus(() => {
      this.drawList();
      this.drawDetail();
    });
  }

  private drawList() {
    this.showList();
    if (this.problem && this.rows.length === 0) {
      fill(this.list, el("p", { class: "empty problem" }, this.problem));
      return;
    }
    if (!this.listed) {
      fill(this.list, el("p", { class: "empty dim" }, "Reading your dictations…"));
      return;
    }
    if (this.rows.length === 0) {
      fill(
        this.list,
        el(
          "p",
          { class: "empty dim" },
          this.query
            ? `No dictation matches “${this.query}”.`
            : this.holdKey
              ? `No dictations yet. Hold ${this.holdKey} and speak in any app.`
              : "No dictations yet.",
        ),
      );
      return;
    }
    const known = days();
    const selected = this.selected()?.id;
    fill(
      this.list,
      // The rows stay; a refresh that failed says so over them.
      this.problem ? el("p", { class: "empty dim" }, `Could not refresh: ${this.problem}`) : null,
      ...byDay(this.rows, known).flatMap(({ day, rows }) => [
        el("div", { class: "said-day", role: "presentation" }, day),
        ...rows.map((row) => this.rowFor(row, row.id === selected)),
      ]),
      this.rows.length >= COUNT
        ? el("p", { class: "empty dim" }, `Newest ${COUNT} shown. Search to find older ones.`)
        : null,
    );
    if (selected) this.list.setAttribute("aria-activedescendant", rowId(selected));
    else this.list.removeAttribute("aria-activedescendant");
  }

  private rowFor(row: HistoryEntry, selected: boolean): HTMLElement {
    const playing = this.playing?.id === row.id;
    const mark: Child = playing
      ? el("span", { class: "mark ok", role: "img", "aria-label": "Playing", ...tip("Playing") }, "▶")
      : row.corrected
        ? el("span", { class: "mark attention", role: "img", "aria-label": "You corrected it", ...tip("You corrected it") }, "✎")
        : el("span", { class: "mark" });
    // Two lines: the words, then when and where, with a mark for playing or corrected.
    const made = el(
      "div",
      { class: "row", role: "option", id: rowId(row.id), "aria-selected": selected ? "true" : "false" },
      row.failure
        ? el("span", { class: "words dim" }, row.failure)
        : el("span", { class: "words" }, flat(row.text)),
      el("span", { class: "meta" }, mark, row.app ? appMark(row.app, row.bundleId) : null, el("span", { class: "row-time" }, when(row).time)),
    );
    made.addEventListener("click", () => {
      this.select(this.rows.findIndex((found) => found.id === row.id));
      this.list.focus();
    });
    return made;
  }

  // Drawn anew: the keys stay on the control they were on.
  private drawDetail() {
    keepFocus(() => this.fillDetail());
  }

  private fillDetail() {
    const row = this.selected();
    if (!row) {
      fill(this.detail, el("p", { class: "empty dim" }, this.listed || this.problem ? "" : "…"));
      return;
    }
    const shown = this.whole?.entry.id === row.id ? this.whole : null;
    const entry = shown?.entry ?? row;
    const { date, time } = when(entry);
    const playing = this.playing?.id === row.id;
    const cleaning = this.cleaning.has(row.id) || entry.cleaning;
    const failed = this.showFailed?.id === row.id ? this.showFailed.why : null;
    // When, the app by its icon and name, and how long was spoken.
    const length = spoken(entry);
    const said: Child[] = [
      `${dayName(date, days())} ${time}`,
      ...(entry.app ? [" · ", appMark(entry.app, entry.bundleId, true)] : []),
      length ? ` · ${length}` : null,
    ];
    fill(
      this.detail,
      el(
        "header",
        { class: "about" },
        el("span", { class: "said-when" }, ...said),
        this.button(solid(playing ? STOP : PLAY), playing ? "Stop" : "Play", "p", () => void this.play(), !entry.hasAudio, entry.noAudio ?? ""),
        this.button(icon([COPY]), "Copy", "c", () => void this.copy()),
        this.button(
          icon([AGAIN]),
          cleaning ? "Cleaning…" : "Clean again",
          "a",
          () => void this.cleanAgain(),
          cleaning || !entry.canCleanAgain,
          cleaning || entry.canCleanAgain ? "" : "Only a dictation with words heard can be cleaned again.",
          cleaning ? "" : "Run cleanup on these words again",
        ),
      ),
      // At the window's foot, as on Meetings, so the buttons never move under the pointer.
      this.said ? shownAt(el("p", { class: "said-line", role: "status" }, this.said, ...(this.undoable === row.id ? [" ", this.undoButton()] : [])), this.saidAt) : null,
      el("p", { class: `words-shown typed${entry.text.length > LONG ? " long" : ""}` }, ...this.typed(entry)),
      // What went wrong or was corrected by hand is never folded away.
      entry.text && entry.failure ? el("p", { class: "said-note problem" }, entry.failure) : null,
      shown?.corrected ? el("p", { class: "said-note" }, "You corrected it to: ", el("span", { class: "words-shown" }, shown.corrected)) : null,
      ...this.fold(entry, shown, failed),
    );
  }

  /** An outlined button with its icon before its words; its key works but is not shown. Its
   * tooltip is `does` where the words alone do not say it. */
  private button(mark: SVGSVGElement, label: string, key: string, act: () => void, disabled = false, why = "", does = ""): HTMLButtonElement {
    const made = el("button", { type: "button", class: "btn", "aria-keyshortcuts": key }, mark, label);
    made.disabled = disabled;
    // The reason it can't be pressed, else what it does and its key.
    if (why) setTip(made, why);
    else setTip(made, does || label, key.toUpperCase());
    made.addEventListener("click", act);
    return made;
  }

  /** The words as typed: the row's own, or why it failed when nothing was. */
  private typed(entry: HistoryEntry): Child[] {
    if (!entry.text && entry.failure) return [el("span", { class: "problem" }, entry.failure)];
    return [entry.text];
  }

  /** The line that opens on what cleanup fixed and how the dictation was made, and those while
   * it is open. */
  private fold(entry: HistoryEntry, shown: DictationDetail | null, failed: string | null): Child[] {
    const line = el(
      "button",
      { type: "button", class: "fold-line", "aria-expanded": this.unfolded ? "true" : "false" },
      icon([FOLD]),
      foldLine(entry, shown),
    );
    line.addEventListener("click", () => {
      this.unfolded = !this.unfolded;
      this.drawDetail();
    });
    if (!this.unfolded) return [line];
    const how = made(entry);
    return [
      line,
      el(
        "div",
        { class: "said-open" },
        // Cleanup that changed nothing has nothing to show: the words heard are the words above.
        entry.cleanupChanged || failed ? el("p", { class: "words-shown changes" }, ...this.changes(shown, failed)) : null,
        how ? el("p", { class: "said-made" }, how) : null,
      ),
    ];
  }

  /** What cleanup fixed: words taken out struck through, words put in on green. */
  private changes(shown: DictationDetail | null, failed: string | null): Child[] {
    if (!shown) return [el("span", { class: failed ? "problem" : "dim" }, failed ?? "…")];
    // The runs are words without the spaces between them.
    return shown.changes.flatMap((run, i) => [
      i > 0 ? " " : null,
      run.kind === "deleted" ? el("del", {}, run.text) : run.kind === "inserted" ? el("ins", {}, run.text) : run.text,
    ]);
  }
}
