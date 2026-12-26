/**
 * The debug window: the stats over the app's log, followed as you dictate or record. Each line
 * shows its local time, the gap since the one before, its area and message, its fields; a rule
 * over each dictation and meeting. Filters, a search, and scrolling back hold the view.
 */
import type { InsightsInfo_Serialize as InsightsInfo, LogTail } from "../bindings";
import { ask } from "./ask";
import { keyed, segmented } from "./controls";
import { el, fill } from "./el";
import { clockMs, contains, gap, readLines, starts, statsRows, type Entry } from "./logs";
import type { Key, Page } from "./page";

/** How often the log is read on. */
const FOLLOW_MS = 1000;

/** The most lines kept; the oldest go first. */
const MAX_ENTRIES = 5000;

/** The most lines drawn at once. */
const SHOWN = 1500;

type Filter = "all" | "dictation" | "meeting" | "warnings";

export class DebugPage implements Page {
  readonly title = "Debug";
  readonly root = el("div", { class: "debug-page" });
  readonly keys: Key[] = [
    ["r", "read the stats again"],
    ["a, d, m", "all lines, dictation's, meeting's"],
    ["w", "warnings and errors only"],
    ["/", "search; esc clears it"],
    ["↑ ↓, page up, page down", "scroll back; the view holds"],
    ["end", "follow the newest line"],
    ["c", "clear the lines shown"],
  ];

  private entries: Entry[] = [];
  private offset: number | null = null;
  private file = "";
  private running: boolean | null = null;
  private stats: [string, string][] = [];
  private filter: Filter = "all";
  private query = "";
  private timer = 0;
  private reading = false;

  private readonly statsBox = el("section", { class: "pane debug-stats" });
  private readonly head = el("header", { class: "pane-head debug-log-head" });
  private readonly list = el("div", { class: "debug-lines", tabindex: "0" });
  private readonly search = el("input", {
    type: "search",
    class: "search",
    placeholder: "Search the log",
    "aria-label": "Search the log",
    spellcheck: "false",
  });

  constructor() {
    this.search.addEventListener("input", () => {
      this.query = this.search.value.trim();
      this.drawLines(true);
    });
    this.search.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        this.search.value = "";
        this.query = "";
        this.search.blur();
        this.drawLines(true);
      }
    });
    fill(
      this.root,
      this.statsBox,
      el("section", { class: "pane debug-log" }, this.head, this.list),
    );
    this.drawHead();
  }

  shown() {
    void this.readStats();
    void this.read();
    window.clearInterval(this.timer);
    this.timer = window.setInterval(() => void this.read(), FOLLOW_MS);
  }

  hidden() {
    window.clearInterval(this.timer);
  }

  focused() {
    void this.read();
  }

  key(event: KeyboardEvent): boolean {
    if (event.metaKey || event.ctrlKey || event.altKey) return false;
    switch (event.key) {
      case "r":
        void this.readStats();
        return true;
      case "a":
        return this.show("all");
      case "d":
        return this.show("dictation");
      case "m":
        return this.show("meeting");
      case "w":
        return this.show("warnings");
      case "c":
        this.entries = [];
        this.drawLines(true);
        return true;
      case "/":
        this.search.focus();
        return true;
      case "End":
        this.list.scrollTop = this.list.scrollHeight;
        return true;
      case "ArrowUp":
        this.list.scrollBy({ top: -40 });
        return true;
      case "ArrowDown":
        this.list.scrollBy({ top: 40 });
        return true;
      case "PageUp":
        this.list.scrollBy({ top: -400 });
        return true;
      case "PageDown":
        this.list.scrollBy({ top: 400 });
        return true;
    }
    return false;
  }

  private show(filter: Filter): boolean {
    this.filter = filter;
    this.drawHead();
    this.drawLines(true);
    return true;
  }

  private async readStats() {
    const answer = await ask<InsightsInfo>({ cmd: "stats" });
    this.stats = answer.ok ? statsRows(answer.data) : [["", "Utter is not running: start it, then press r."]];
    fill(
      this.statsBox,
      el("header", { class: "pane-head" }, el("strong", {}, "Stats"), keyed("Read again", "r", () => void this.readStats())),
      el("dl", { class: "stats" }, ...this.stats.flatMap(([label, value]) => [el("dt", {}, label), el("dd", {}, value)])),
    );
  }

  /** Reads the log on from where it was read to. */
  private async read() {
    if (this.reading) return;
    this.reading = true;
    const answer = await ask<LogTail>(
      { cmd: "debug.log", args: this.offset === null ? {} : { after: this.offset } },
    );
    this.reading = false;
    const was = this.running;
    this.running = answer.ok;
    if (!answer.ok) {
      if (was !== false) this.drawHead();
      return;
    }
    this.file = answer.data.file;
    const rotated = this.offset !== null && answer.data.offset < this.offset;
    this.offset = answer.data.offset;
    if (rotated) this.entries = [];
    if (answer.data.lines.length === 0) {
      if (was !== true) this.drawHead();
      return;
    }
    readLines(answer.data.lines, this.entries);
    if (this.entries.length > MAX_ENTRIES) this.entries.splice(0, this.entries.length - MAX_ENTRIES);
    this.drawHead();
    this.drawLines(false);
  }

  private shows(entry: Entry): boolean {
    if (this.filter === "warnings" && entry.level !== "WARN" && entry.level !== "ERROR") return false;
    if ((this.filter === "dictation" || this.filter === "meeting") && entry.group !== this.filter) return false;
    return !this.query || contains(entry, this.query);
  }

  private drawHead() {
    fill(
      this.head,
      el(
        "div",
        { class: "debug-title" },
        el("strong", {}, "Utter log"),
        el("span", { class: this.running === false ? "problem sm" : "ok sm" }, this.running === false ? "● not running" : "● running"),
        el("span", { class: "dim sm debug-file" }, this.file),
      ),
      el("label", { class: "find" }, this.search),
      segmented(
        "Lines shown",
        [
          { value: "all", shown: "All" },
          { value: "dictation", shown: "Dictation" },
          { value: "meeting", shown: "Meeting" },
          { value: "warnings", shown: "Warnings" },
        ],
        this.filter,
        (picked) => this.show(picked as Filter),
      ),
    );
  }

  /** Draws the lines shown; one scrolled back holds unless `jump`, else it follows the newest. */
  private drawLines(jump: boolean) {
    const following = jump || this.list.scrollHeight - this.list.scrollTop - this.list.clientHeight < 40;
    const shown = this.entries.filter((entry) => this.shows(entry)).slice(-SHOWN);
    let before: number | null = null;
    const rows: HTMLElement[] = [];
    for (const entry of shown) {
      const begins = starts(entry);
      if (begins) rows.push(el("div", { class: `rule ${entry.group}` }, el("span", {}, begins)));
      const warn = entry.level === "WARN" || entry.level === "ERROR";
      rows.push(
        el(
          "div",
          { class: `entry ${warn ? "warned" : ""} ${entry.level === "ERROR" ? "errored" : ""}` },
          el("span", { class: "time" }, entry.ms === null ? "" : clockMs(entry.ms)),
          el("span", { class: "gap" }, entry.ms !== null && before !== null ? gap(entry.ms - before) : ""),
          el("span", { class: "flag" }, warn ? "!" : ""),
          el("span", { class: `area ${entry.group}` }, entry.area),
          el(
            "span",
            { class: "log-said" },
            el("span", { class: "message" }, entry.message),
            ...entry.fields.map(([key, value]) => el("span", { class: "field" }, ` ${key}=`, el("span", { class: "value" }, value))),
            ...entry.more.map((line) => el("div", { class: "more" }, line)),
          ),
        ),
      );
      if (entry.ms !== null) before = entry.ms;
    }
    if (rows.length === 0) rows.push(el("p", { class: "empty dim" }, this.entries.length ? "No line matches." : "Reading the log…"));
    fill(this.list, ...rows);
    if (following) this.list.scrollTop = this.list.scrollHeight;
  }
}
