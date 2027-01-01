/**
 * ⌘K (Ctrl+K on Windows): one box over the window that finds meetings (by what was said too,
 * `meeting.search`), dictations, words and settings, and runs a few actions: start or stop a
 * meeting, write in today's note. With nothing typed it shows the actions and the
 * newest meetings and dictations. ↑↓ move, ↵ opens or runs, Esc closes.
 */
import type {
  DictionaryInfo_Serialize as DictionaryInfo,
  HistoryEntry_Serialize as HistoryEntry,
  MeetingHit_Serialize as MeetingHit,
  MeetingRow_Serialize as MeetingRow,
} from "../bindings";
import { ask } from "./ask";
import { appMark, byHandMark } from "./app-icon";
import { el, fill, icon, type Child } from "./el";
import { clockAt, dayMonth } from "./meetings";
import { isLeaving, leave, stay } from "./motion";

/** A setting ⌘K can open: its Settings section, and the row's name and line. */
export interface SettingEntry {
  section: string;
  sectionTitle: string;
  /** The row's name; none for the section itself. */
  label: string | null;
  sub: string;
}

/** What ⌘K asks of the window to land on what was picked. */
export interface Host {
  openMeeting(id: string): void;
  /** Dictation, searched for `query`, on the dictation `id`. */
  showDictation(query: string, id: string): void;
  /** Writing's Words, searched for `word`, on it. */
  showWord(word: string): void;
  /** Settings on `section`, at the row named `label`. */
  openSettings(section: string, label: string | null): void;
  /** Whether a meeting records now. */
  recording(): boolean;
  startMeeting(): void;
  stopMeeting(): void;
  /** Opens the note pop-up, saying so if it does not open. */
  addNote(): void;
  /** The settings ⌘K can open, as they show now. */
  settings(): Promise<SettingEntry[]>;
}

/** The groups, in the order they show while typing. */
export const GROUPS = [
  "Actions",
  "Meetings",
  "Dictations",
  "Words",
  "Settings",
] as const;
type Group = (typeof GROUPS)[number] | "Recent";

/** One row of the panel. */
export interface Item {
  group: Group;
  icon: string[];
  title: string;
  sub?: string;
  meta?: string;
  /** The app it came from, by its icon after the meta, as Dictation and Meetings show it. */
  mark?: () => Child;
  /** More words it is found by, never shown. */
  also?: string;
  /** Newest first among the Recent. */
  at?: number;
  /** What a Recent row is, so meetings and dictations each keep their share. */
  kind?: "meeting" | "dictation";
  run: () => void;
}

/** How many rows a group shows. */
const PER_GROUP = 4;
/** How many of the newest meetings, and of the newest dictations, show with nothing typed. */
const RECENT = 2;
/** How long the search waits for the next letter before asking Utter. */
const TYPING_MS = 120;

const ICONS = {
  search: ["M11 4a7 7 0 1 0 0 14a7 7 0 1 0 0-14zM20 20l-4-4"],
  record: [
    "M12 5a7 7 0 1 0 0 14a7 7 0 1 0 0-14z",
    "M12 10a2 2 0 1 0 0 4a2 2 0 1 0 0-4z",
  ],
  stop: ["M7 7h10v10H7z"],
  note: ["M6 4h12v16H6zM9 9h6M9 13h6"],
  meeting: ["M3 10v4M7 6v12M11 3v18M15 8v8M19 5v14"],
  dictation: ["M4 6h16M4 12h11M4 18h13"],
  word: ["M4 19 9.5 5 15 19M6.2 14.5h6.6M16 10h5M16 15h5"],
  gear: [
    "M12 9a3 3 0 1 0 0 6a3 3 0 1 0 0-6z",
    "M12 2v3M12 19v3M2 12h3M19 12h3",
  ],
};

/** The lowercase words of what was typed. */
export function wordsOf(query: string): string[] {
  return query.toLowerCase().split(/\s+/).filter(Boolean);
}

/** Whether every one of `words` is in the item's title, line or extra words. */
export function matches(item: Item, words: string[]): boolean {
  const text =
    `${item.title} ${item.sub ?? ""} ${item.also ?? ""}`.toLowerCase();
  return words.every((word) => text.includes(word));
}

/** The rows to show, in their groups' order, at most four a group: while typing the five groups,
 * else Actions then Recent: the newest two meetings and the newest two dictations, newest first,
 * so many dictations never crowd the meetings out. */
export function arrange(items: Item[], typed: boolean): Item[] {
  if (!typed) {
    const newest = (kind: Item["kind"]) =>
      items
        .filter((item) => item.group === "Recent" && item.kind === kind)
        .sort((a, b) => (b.at ?? 0) - (a.at ?? 0))
        .slice(0, RECENT);
    const recent = [...newest("meeting"), ...newest("dictation")].sort(
      (a, b) => (b.at ?? 0) - (a.at ?? 0),
    );
    return [...items.filter((item) => item.group === "Actions"), ...recent];
  }
  return GROUPS.flatMap((group) =>
    items.filter((item) => item.group === group).slice(0, PER_GROUP),
  );
}

/** `text` in pieces, each saying whether it is one of `words`, whatever its case. */
export function pieces(
  text: string,
  words: string[],
): { text: string; hit: boolean }[] {
  if (words.length === 0) return [{ text, hit: false }];
  const escaped = words.map((word) =>
    word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"),
  );
  const pattern = new RegExp(`(${escaped.join("|")})`, "gi");
  return text
    .split(pattern)
    .map((part, index) => ({ text: part, hit: index % 2 === 1 }))
    .filter((piece) => piece.text !== "");
}

/** `text` with each of `words` marked, as nodes (never markup). */
function marked(text: string, words: string[]): Child[] {
  return pieces(text, words).map((piece) =>
    piece.hit ? el("mark", {}, piece.text) : piece.text,
  );
}

/** A dictation's `recorded` (`2026-11-13 11:27`, local) in Unix ms. */
export function recordedMs(recorded: string): number {
  return new Date(recorded.replace(" ", "T")).getTime();
}

/** A meeting's mark: the call's app by its icon, or by hand. */
function meetingMark(meeting: MeetingRow): () => Child {
  return () => (meeting.source === "manual" || !meeting.appName ? byHandMark() : appMark(meeting.appName));
}

/** Whether two rows, drawn apart, are the same thing. */
function sameItem(a: Item, b: Item): boolean {
  return a.group === b.group && a.title === b.title && a.meta === b.meta && a.sub === b.sub;
}

/** The stretch of `text` around the first of `words` it holds, when that is past what a row's
 * first line shows; else null. */
export function excerpt(text: string, words: string[]): string | null {
  const lower = text.toLowerCase();
  const found = words
    .map((word) => lower.indexOf(word))
    .filter((at) => at >= 0);
  if (found.length === 0) return null;
  const at = Math.min(...found);
  if (at < EXCERPT_AFTER) return null;
  const start = text.lastIndexOf(" ", at - 24) + 1;
  const flat = text.slice(start, at + 90).replace(/\s+/g, " ").trim();
  return `…${flat}…`;
}

/** How far into a dictation a match must be to get its own line: about what one row shows. */
const EXCERPT_AFTER = 60;

/** "1 Dec · 17:21". */
function when(ms: number): string {
  return `${dayMonth(ms)} · ${clockAt(ms)}`;
}

/** The ⌘K panel over the window, open or not. */
export class CommandK {
  readonly root = el("div", { class: "cmdk-back", hidden: true });
  private readonly input = el("input", {
    class: "cmdk-input",
    type: "text",
    placeholder: "Search meetings, dictations, words and settings",
    "aria-label": "Search everything",
    role: "combobox",
    "aria-expanded": "true",
    "aria-controls": "cmdk-list",
    "aria-autocomplete": "list",
    spellcheck: "false",
    autocomplete: "off",
  });
  private readonly list = el("div", {
    class: "cmdk-list",
    id: "cmdk-list",
    role: "listbox",
    "aria-label": "Results",
  });
  private shown: Item[] = [];
  /** The number of results, said to a screen reader as they change. */
  private readonly count = el("span", { class: "hidden-label", role: "status" });
  private at = 0;
  private timer = 0;
  /** Counts the searches asked, so an answer to an older one is dropped. */
  private asked = 0;
  /** Where the focus was before ⌘K, to give it back. */
  private before: Element | null = null;
  /** The actions and settings, read on opening. */
  private local: Item[] = [];
  /** Each meeting's app mark by its id, read on opening, so a found meeting shows it as Recent does. */
  private marks = new Map<string, () => Child>();
  /** What was typed when the list was last drawn in full; null while a search is still due. */
  private drawnFor: string | null = null;
  /** Enter came while the list was out of date: pick once the search for the box answers. */
  private pending = false;

  constructor(private readonly host: Host) {
    const mod = navigator.userAgent.includes("Mac") ? "⌘" : "Ctrl";
    fill(
      this.root,
      el(
        "div",
        { class: "cmdk", role: "dialog", "aria-modal": "true", "aria-label": "Search" },
        el("label", { class: "cmdk-q" }, icon(ICONS.search), this.input),
        this.list,
        this.count,
        el(
          "div",
          { class: "cmdk-foot" },
          el("span", {}, el("kbd", {}, "↑"), el("kbd", {}, "↓"), " move"),
          el("span", {}, el("kbd", {}, "↵"), " open"),
          el("span", {}, el("kbd", {}, "esc"), " or ", el("kbd", {}, `${mod} K`), " close"),
        ),
      ),
    );
    this.input.addEventListener("input", () => {
      this.drawnFor = null;
      this.pending = false;
      window.clearTimeout(this.timer);
      this.timer = window.setTimeout(() => void this.search(), TYPING_MS);
    });
    this.input.addEventListener("keydown", (event) => this.key(event));
    this.root.addEventListener("mousedown", (event) => {
      // A click on the dim around the panel closes it.
      if (event.target === this.root) this.close();
      // A press on a row keeps the focus in the box, so Tab and the keys stay in the panel.
      else if (event.target !== this.input) event.preventDefault();
    });
  }

  get open(): boolean {
    return !this.root.hidden && !isLeaving(this.root);
  }

  show() {
    if (this.open) return;
    this.before = document.activeElement;
    this.input.value = "";
    this.drawnFor = null;
    this.pending = false;
    this.at = 0;
    stay(this.root);
    this.root.hidden = false;
    this.input.focus();
    this.local = [];
    this.lastQuery = null;
    this.draw([]);
    void this.readLocal().then(() => this.search());
  }

  close() {
    if (!this.open) return;
    leave(this.root, () => (this.root.hidden = true));
    window.clearTimeout(this.timer);
    this.asked++;
    if (this.before instanceof HTMLElement) this.before.focus();
  }

  /** The panel's keys; each one it uses goes no further, so Escape doesn't also leave Settings. */
  private key(event: KeyboardEvent) {
    const take = () => {
      event.preventDefault();
      event.stopPropagation();
    };
    if (event.key === "Escape") {
      take();
      this.close();
    } else if (
      event.key === "ArrowDown" ||
      (event.ctrlKey && event.key === "n")
    ) {
      take();
      this.select(this.at + 1);
    } else if (
      event.key === "ArrowUp" ||
      (event.ctrlKey && event.key === "p")
    ) {
      take();
      this.select(this.at - 1);
    } else if (event.key === "Tab") {
      // The panel is modal: Tab moves the selection, never out to the page behind.
      take();
      this.select(this.at + (event.shiftKey ? -1 : 1));
    } else if (event.key === "Enter") {
      take();
      if (this.drawnFor === this.input.value.trim()) this.pick(this.at);
      else {
        // The list still shows an older search: search for the box now and pick from that.
        this.pending = true;
        window.clearTimeout(this.timer);
        void this.search();
      }
    }
  }

  /** The actions as they stand now, and the settings. */
  private async readLocal() {
    const [settings, meetings] = await Promise.all([this.host.settings(), ask<MeetingRow[]>({ cmd: "meeting.list" })]);
    this.marks = new Map(meetings.ok ? meetings.data.map((meeting) => [meeting.id, meetingMark(meeting)]) : []);
    const actions: Item[] = [];
    if (this.host.recording()) {
      actions.push({
        group: "Actions",
        icon: ICONS.stop,
        title: "Stop the meeting",
        also: "end recording",
        run: () => this.host.stopMeeting(),
      });
    } else {
      actions.push({
        group: "Actions",
        icon: ICONS.record,
        title: "Start a meeting",
        sub: "Records both sides of a call",
        also: "record call",
        run: () => this.host.startMeeting(),
      });
    }
    actions.push({
      group: "Actions",
      icon: ICONS.note,
      title: "Add to today's note",
      also: "write day notes",
      run: () => this.host.addNote(),
    });
    const found: Item[] = settings.map((entry) => ({
      group: "Settings",
      icon: ICONS.gear,
      title: entry.label ?? entry.sectionTitle,
      sub: entry.sub,
      meta: entry.label ? entry.sectionTitle : "Settings",
      also: "settings",
      run: () => this.host.openSettings(entry.section, entry.label),
    }));
    this.local = [...actions, ...found];
  }

  /** Finds what is typed: the actions and settings here, the rest from Utter. */
  private async search() {
    const query = this.input.value.trim();
    const words = wordsOf(query);
    const asked = ++this.asked;
    const local = words.length
      ? this.local.filter((item) => matches(item, words))
      : this.local.filter((item) => item.group === "Actions");
    // The actions and settings at once, then the rest when Utter answers. A new query lights its
    // first row; the second draw keeps the same item lit, wherever the new rows put it.
    const fresh = query !== this.lastQuery;
    this.lastQuery = query;
    this.failed = [];
    this.draw(arrange(local, words.length > 0), words, !fresh);
    const found = words.length ? await this.remote(query) : await this.recent();
    if (asked !== this.asked || !this.open) return;
    this.failed = found.failed;
    this.drawnFor = query;
    this.draw(arrange([...local, ...found.items], words.length > 0), words, true);
    if (this.pending) {
      this.pending = false;
      this.pick(this.at);
    }
  }

  /** The query the list was last drawn for. */
  private lastQuery: string | null = null;
  /** The kinds Utter could not search for the query drawn, said under the rows. */
  private failed: string[] = [];

  /** The meetings, dictations and words `query` finds. */
  private async remote(query: string): Promise<{ items: Item[]; failed: string[] }> {
    const [meetings, dictations, dictionary] = await Promise.all([
      ask<MeetingHit[]>({
        cmd: "meeting.search",
        args: { query, limit: PER_GROUP },
      }),
      ask<HistoryEntry[]>({
        cmd: "history.list",
        args: { query, limit: PER_GROUP },
      }),
      ask<DictionaryInfo>({ cmd: "words.list", args: { query } }),
    ]);
    const failed = [
      meetings.ok ? null : "meetings",
      dictations.ok ? null : "dictations",
      dictionary.ok ? null : "words",
    ].filter((name): name is string => name !== null);
    const items = [
      ...(meetings.ok
        ? meetings.data.map((hit) =>
            this.meetingItem(
              "Meetings",
              hit.id,
              hit.title,
              hit.quote,
              hit.startedMs,
              this.marks.get(hit.id),
            ),
          )
        : []),
      ...(dictations.ok
        ? dictations.data.map((dictation) =>
            this.dictationItem("Dictations", dictation, query),
          )
        : []),
      ...(dictionary.ok
        ? dictionary.data.words.map((word): Item => ({
            group: "Words",
            icon: ICONS.word,
            title: word.word,
            sub: word.write
              ? `Written as ${word.write}`
              : word.learned
                ? "Learned from a fix"
                : "You added it",
            meta: `used ${word.useCount} ${word.useCount === 1 ? "time" : "times"}`,
            run: () => this.host.showWord(word.word),
          }))
        : []),
    ];
    return { items, failed };
  }

  /** The newest meetings and dictations, for an empty box. */
  private async recent(): Promise<{ items: Item[]; failed: string[] }> {
    const [meetings, dictations] = await Promise.all([
      ask<MeetingRow[]>({ cmd: "meeting.list" }),
      ask<HistoryEntry[]>({
        cmd: "history.list",
        args: { query: "", limit: RECENT },
      }),
    ]);
    const newest = meetings.ok
      ? [...meetings.data]
          .sort((a, b) => b.startedMs - a.startedMs)
          .slice(0, RECENT)
      : [];
    const failed = [meetings.ok ? null : "meetings", dictations.ok ? null : "dictations"].filter(
      (name): name is string => name !== null,
    );
    const items = [
      ...newest.map((meeting) =>
        this.meetingItem(
          "Recent",
          meeting.id,
          meeting.title,
          meeting.gist ?? null,
          meeting.startedMs,
          meetingMark(meeting),
        ),
      ),
      ...(dictations.ok
        ? dictations.data.map((dictation) =>
            this.dictationItem("Recent", dictation, ""),
          )
        : []),
    ];
    return { items, failed };
  }

  private meetingItem(
    group: Group,
    id: string,
    title: string,
    sub: string | null,
    startedMs: number,
    mark?: () => Child,
  ): Item {
    return {
      group,
      icon: ICONS.meeting,
      title,
      sub: sub ?? undefined,
      meta: when(startedMs),
      mark,
      at: startedMs,
      kind: "meeting",
      run: () => this.host.openMeeting(id),
    };
  }

  private dictationItem(
    group: Group,
    dictation: HistoryEntry,
    query: string,
  ): Item {
    const ms = recordedMs(dictation.recorded);
    const text = dictation.text || dictation.failure || "(nothing heard)";
    return {
      group,
      icon: ICONS.dictation,
      title: text,
      // A match past the first line shows on a line of its own.
      sub: excerpt(text, wordsOf(query)) ?? undefined,
      kind: "dictation",
      meta: when(ms),
      mark: dictation.app ? () => appMark(dictation.app as string, dictation.bundleId) : undefined,
      at: ms,
      run: () => this.host.showDictation(query, dictation.id),
    };
  }

  /** Draws `items`; `keep` lights the item lit before (by what it is), else the first row. */
  private draw(items: Item[], words: string[] = [], keep = false) {
    const typed = this.input.value.trim();
    const lit = keep ? this.shown[this.at] : undefined;
    const same = lit ? items.findIndex((item) => sameItem(item, lit)) : -1;
    this.shown = items;
    // An empty box lights no row until an arrow is pressed, so Enter never stops a meeting.
    this.at = same >= 0 ? same : typed ? 0 : -1;
    // Utter has not answered for what is typed yet.
    const searching = typed !== "" && this.drawnFor !== typed;
    const failures = this.failed.map((name) =>
      el("div", { class: "cmdk-empty" }, `Couldn't search ${name}. Try again.`),
    );
    this.count.textContent = searching
      ? "Searching…"
      : items.length === 0
        ? typed
          ? "No results"
          : ""
        : items.length === 1
          ? "1 result"
          : `${items.length} results`;
    if (items.length === 0) {
      fill(
        this.list,
        typed
          ? el(
              "div",
              { class: "cmdk-empty" },
              searching
                ? "Searching…"
                : this.failed.length
                  ? ""
                  : `Nothing matches “${typed}”. Meetings are searched by what was said too; try fewer words.`,
            )
          : null,
        ...failures,
      );
      this.light();
      return;
    }
    const groups: HTMLElement[] = [];
    let rows: HTMLElement[] = [];
    let group: Group | null = null;
    const close = () => {
      if (group === null) return;
      const head = el("div", { class: "cmdk-group", "aria-hidden": "true" }, group);
      groups.push(el("div", { role: "group", "aria-label": group }, head, ...rows));
      rows = [];
    };
    items.forEach((item, index) => {
      if (item.group !== group) {
        close();
        group = item.group;
      }
      const row = el(
        "div",
        { class: "cmdk-item", role: "option", id: `cmdk-${index}` },
        el("span", { class: "cmdk-icon" }, icon(item.icon)),
        el(
          "span",
          { class: "cmdk-words" },
          el("span", { class: "cmdk-title" }, ...marked(item.title, words)),
          item.sub
            ? el("span", { class: "cmdk-sub" }, ...marked(item.sub, words))
            : null,
        ),
        item.meta || item.mark ? el("span", { class: "cmdk-meta" }, item.mark?.() ?? null, item.meta ?? null) : null,
        el("span", { class: "cmdk-go", "aria-hidden": "true" }, "↵"),
      );
      row.addEventListener("mousemove", () => {
        if (this.at !== index) this.select(index);
      });
      row.addEventListener("click", () => this.pick(index));
      rows.push(row);
    });
    close();
    fill(this.list, ...groups, ...failures);
    this.light();
  }

  private select(index: number) {
    if (this.shown.length === 0) return;
    this.at = Math.max(0, Math.min(this.shown.length - 1, index));
    this.light();
  }

  private light() {
    this.list.querySelectorAll(".cmdk-item").forEach((row) => {
      const on = row.id === `cmdk-${this.at}`;
      row.classList.toggle("on", on);
      row.setAttribute("aria-selected", on ? "true" : "false");
    });
    if (this.at >= 0 && this.shown.length > 0) this.input.setAttribute("aria-activedescendant", `cmdk-${this.at}`);
    else this.input.removeAttribute("aria-activedescendant");
    this.list
      .querySelector(".cmdk-item.on")
      ?.scrollIntoView({ block: "nearest" });
  }

  private pick(index: number) {
    const item = this.shown[index];
    if (!item) return;
    this.before = null;
    this.close();
    item.run();
  }
}
