/**
 * The Writing page: the heading with its tab's line and Add, the tabs
 * (Words and Snippets), a search, and the tab's table, each row's Edit and Delete shown on hover
 * or once it is selected. To the window and `utter --page` the page is `words`. Adding and editing happen in a small sheet, deleting
 * after a dialog asks (`writing-sheet.ts`). What was copied adds its new words (⌘V on the page).
 */
import type { DictionaryInfo_Serialize as DictionaryInfo, SnippetInfo, Word_Serialize as Word } from "../bindings";
import { ask } from "./ask";
import { MOD } from "./choices";
import {
  addedShown,
  copiedWords,
  heardShown,
  snippetPreview,
  usedShown,
  wordShown,
} from "./dictionary";
import { el, fill, icon, type Child } from "./el";
import { tip } from "./tip";
import type { Key, Page } from "./page";
import { pageHead } from "./page-head";
import { confirmSheet, editSheet, pickSheet, sheetOpen, type Outcome } from "./writing-sheet";
import "./writing.css";

/** How long a line saying what was done stays in place of the tab's line. */
const SAID_MS = 4000;
/** How long a deleted word's Undo stays. */
const UNDO_MS = 8000;

/** How long a search waits for the next letter before asking. */
const TYPING_MS = 200;

type Tab = "words" | "snippets";

/** Each tab's line under the heading. */
const INTRO: Record<Tab, string> = {
  words: "Names and terms Utter should always get right. It learns when you fix its words after it types them.",
  snippets: "Phrases you say, and the text Utter pastes for them.",
};

/** Icons, on a 24-unit grid. */
const PLUS = "M12 5v14M5 12h14";
const LENS = "M11 4a7 7 0 1 0 0 14a7 7 0 1 0 0-14zM20 20l-4-4";
const PEN = "M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z";
const TRASH = "M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3";

export class WordsPage implements Page {
  /** The page's name to the window (`utter --page words`); the heading says Writing. */
  readonly title = "Words";
  readonly root = el("div", { class: "words-page" });
  readonly keys: Key[] = [
    ["← →", "Words, Snippets"],
    ["↑ ↓", "move"],
    ["a", "add a word"],
    ["s", "add a snippet"],
    ["e, enter", "edit the one selected"],
    ["d", "delete the one selected"],
    [`v, ${MOD}V`, "add the words copied"],
    ["/", "search; esc clears it"],
  ];

  private dictionary: DictionaryInfo | null = null;
  private problem: string | null = null;
  private tab: Tab = "words";
  /** The row the arrow keys selected, none until they are used. */
  private at: number | null = null;
  private query = "";
  private said: string | null = null;
  private saidTimer = 0;
  /** A word is being deleted. */
  private removing = false;
  /** The word deleted, while its Undo shows. */
  private undoable: { id: string } | null = null;
  private typingTimer = 0;
  private visible = false;

  private readonly intro = el("span", { "aria-live": "polite" });
  private readonly addLabel = el("span", {});
  private readonly tabs = el("div", { class: "writing-tabs", role: "tablist", "aria-label": "Writing" });
  private readonly search = el("input", { type: "search", class: "search", spellcheck: "false" });
  private readonly table = el("div", { class: "writing-table", role: "listbox", tabindex: "0" });

  constructor() {
    this.search.addEventListener("input", () => {
      window.clearTimeout(this.typingTimer);
      this.typingTimer = window.setTimeout(() => {
        this.query = this.search.value.trim();
        void this.load();
      }, TYPING_MS);
    });
    this.search.addEventListener("keydown", (event) => {
      if (event.key === "Escape") {
        event.preventDefault();
        this.search.value = "";
        this.search.blur();
        this.query = "";
        void this.load();
      } else if (event.key === "Enter" || event.key === "ArrowDown") {
        event.preventDefault();
        this.search.blur();
      }
    });
    // ⌘V on the page, with no field or pop-up taking it, adds the words copied.
    document.addEventListener("paste", (event) => {
      if (!this.visible || sheetOpen() || isField(document.activeElement)) return;
      const copied = event.clipboardData?.getData("text/plain") ?? "";
      event.preventDefault();
      void this.addCopied(copied);
    });
    const add = el("button", { type: "button", class: "btn" }, icon([PLUS]), this.addLabel);
    add.addEventListener("click", () => this.add());
    fill(
      this.root,
      pageHead("Writing", this.intro, add),
      this.tabs,
      el(
        "div",
        { class: "writing-list" },
        el("label", { class: "side-search page-find" }, icon([LENS]), this.search),
        this.table,
      ),
    );
    this.draw();
  }

  shown() {
    this.visible = true;
    void this.load();
  }

  hidden() {
    this.visible = false;
  }

  focused() {
    if (this.visible) void this.load();
  }

  key(event: KeyboardEvent): boolean {
    if (event.metaKey || event.ctrlKey || event.altKey || sheetOpen()) return false;
    switch (event.key) {
      case "ArrowLeft":
      case "ArrowRight":
        this.pick(this.tab === "words" ? "snippets" : "words");
        return true;
      case "ArrowDown":
      case "j":
        this.move(1);
        return true;
      case "ArrowUp":
      case "k":
        this.move(-1);
        return true;
      case "a":
        this.editWord(null);
        return true;
      case "s":
        this.editSnippet(null);
        return true;
      case "e":
      case "Enter": {
        const row = this.selected();
        if (row) this.edit(row);
        return true;
      }
      case "d": {
        const row = this.selected();
        if (row) this.remove(row);
        return true;
      }
      case "v":
        void this.pasteCopied();
        return true;
      case "/":
        this.search.focus();
        this.search.select();
        return true;
    }
    return false;
  }

  private rows(): (Word | SnippetInfo)[] {
    if (!this.dictionary) return [];
    return this.tab === "words" ? this.dictionary.words : this.dictionary.snippets;
  }

  /** Words searched for `word` (⌘K's pick), on it. */
  async showWord(word: string) {
    window.clearTimeout(this.typingTimer);
    this.tab = "words";
    this.search.value = word;
    this.query = word;
    await this.load();
    const at = this.rows().findIndex((row) => "word" in row && row.word === word);
    this.at = at >= 0 ? at : null;
    this.draw();
    this.table.querySelector(".writing-row.on")?.scrollIntoView({ block: "nearest" });
  }

  private selected(): Word | SnippetInfo | undefined {
    return this.at === null ? undefined : this.rows()[this.at];
  }

  private pick(tab: Tab) {
    if (tab === this.tab) return;
    this.tab = tab;
    this.at = null;
    this.draw();
  }

  private move(by: number) {
    const rows = this.rows();
    if (rows.length === 0) return;
    this.at = this.at === null ? (by > 0 ? 0 : rows.length - 1) : Math.max(0, Math.min(rows.length - 1, this.at + by));
    this.drawTable();
    this.table.querySelector(".writing-row.on")?.scrollIntoView({ block: "nearest" });
  }

  /** Lists the words and snippets again; Settings asks as it opens, so its last section is
   * there at full length before it is scrolled to. */
  async load() {
    const query = this.query;
    const answer = await ask<DictionaryInfo>({ cmd: "words.list", args: { query } });
    // A search typed since asks for itself.
    if (query !== this.query) return;
    if (answer.ok) {
      this.dictionary = answer.data;
      this.problem = null;
      if (this.at !== null) this.at = Math.min(this.at, this.rows().length - 1);
      if (this.at !== null && this.at < 0) this.at = null;
    } else this.problem = answer.error;
    this.draw();
  }

  /** Sends `requests` one after another, stops at the first refused, then lists again; answers
   * why one was refused, or null. */
  private async change(requests: Parameters<typeof ask>[0][]): Outcome {
    for (const request of requests) {
      const answer = await ask<DictionaryInfo>(request);
      if (!answer.ok) {
        await this.load();
        return answer.error;
      }
    }
    await this.load();
    return null;
  }

  /** The heading's Add: a word on Words, a snippet on Snippets. */
  private add() {
    if (this.tab === "words") this.editWord(null);
    else this.editSnippet(null);
  }

  private edit(row: Word | SnippetInfo) {
    if ("word" in row) this.editWord(row);
    else this.editSnippet(row);
  }

  private editWord(was: Word | null) {
    editSheet(
      was ? "Edit word" : "Add word",
      [
        { label: "Word", value: was?.word ?? "", placeholder: "As it should be spelled" },
        { label: "Type it as", value: was?.write ?? "", placeholder: "Leave empty to type the word itself" },
      ],
      was ? "Save" : "Add",
      async ([word, write]) => {
        if (!word.trim()) return "Type the word first.";
        return this.change([{ cmd: "words.add", args: { word: word.trim(), write: write.trim(), was: was?.word } }]);
      },
      was
        ? undefined
        : `Type it as: say “my email” and Utter types the address. Or copy a list of words and press ${MOD}V on this page.`,
    );
  }

  private editSnippet(was: SnippetInfo | null) {
    editSheet(
      was ? "Edit snippet" : "Add snippet",
      [
        { label: "When you say", value: was?.command ?? "", placeholder: "For example, my address" },
        { label: "Utter pastes", value: was?.payload ?? "", lines: true },
      ],
      was ? "Save" : "Add",
      async ([command, payload]) => {
        if (!command.trim() || !payload.trim()) return "A snippet needs what you say and what it pastes.";
        const args = { command: command.trim(), payload, was: was?.command };
        return this.change([{ cmd: "words.snippet_add", args }]);
      },
    );
  }

  /** Deletes a word at once, with Undo for a while. A press while one is being deleted does
   * nothing, so a double click takes one word. */
  private async removeWord(word: Word) {
    if (this.removing) return;
    this.removing = true;
    const why = await this.change([{ cmd: "words.rm", args: { word: word.id } }]);
    this.removing = false;
    if (why === null) this.say(`Deleted “${word.word}”.`, { id: word.id });
    else this.say(why);
  }

  /** Deletes a word at once; asks first for a snippet, which has no Undo. */
  private remove(row: Word | SnippetInfo) {
    if ("word" in row) {
      void this.removeWord(row);
    } else {
      confirmSheet(`Delete “${row.command}”?`, "Saying it no longer pastes the text.", () =>
        this.change([{ cmd: "words.snippet_rm", args: { command: row.id } }]),
      );
    }
  }

  /** Reads what was copied, or says to press ⌘V where the webview does not let a page read it. */
  private async pasteCopied() {
    try {
      await this.addCopied(await navigator.clipboard.readText());
    } catch {
      this.say(`Press ${MOD}V on this page to add the words copied.`);
    }
  }

  private async addCopied(copied: string) {
    const known = this.dictionary?.words.map((word) => word.word) ?? [];
    const found = copiedWords(copied, known);
    if (found.words.length === 0) return this.say("What was copied has no word that is not in Words.");
    // Nothing is added until the words are seen and picked.
    const more = found.more > 0 ? ` ${found.more} more were left out; copy fewer at a time.` : "";
    pickSheet("Add copied words", `Untick any you don't want Utter to listen for.${more}`, found.words, async (chosen) => {
      const why = await this.change(chosen.map((word) => ({ cmd: "words.add" as const, args: { word, write: "" } })));
      if (why === null) this.say(`Added ${chosen.join(", ")}.`, null, chosen.length);
      return why;
    });
  }

  /** Says `words` in place of the tab's line for a while, longer for more `count`; with
   * `undo`, an Undo for that deleted word. */
  private say(words: string, undo: { id: string } | null = null, count = 1) {
    this.said = words;
    this.undoable = undo;
    window.clearTimeout(this.saidTimer);
    this.saidTimer = window.setTimeout(
      () => {
        this.said = null;
        this.undoable = null;
        this.drawHead();
      },
      undo ? UNDO_MS : SAID_MS + Math.min(count - 1, 10) * 500,
    );
    this.drawHead();
  }

  private undoButton(): HTMLElement {
    const button = el("button", { type: "button", class: "link-button" }, "Undo");
    button.addEventListener("click", () => void this.undoDelete());
    return button;
  }

  /** Puts the word deleted back, with the ways it was heard and its counts. */
  private async undoDelete() {
    const undo = this.undoable;
    if (!undo) return;
    this.undoable = null;
    const answer = await ask<DictionaryInfo>({ cmd: "words.restore", args: { word: undo.id } });
    await this.load();
    this.say(answer.ok ? "Put back." : answer.error);
  }

  private draw() {
    this.drawHead();
    this.drawTabs();
    this.drawTable();
  }

  private drawHead() {
    fill(this.intro, this.said ?? INTRO[this.tab], ...(this.said && this.undoable ? [" ", this.undoButton()] : []));
    this.addLabel.textContent = this.tab === "words" ? "Add word" : "Add snippet";
    const total = this.tab === "words" ? this.dictionary?.totalWords : this.dictionary?.totalSnippets;
    const placeholder = !total ? `Search ${this.tab}` : `Search ${total} ${total === 1 ? this.tab.slice(0, -1) : this.tab}`;
    this.search.placeholder = placeholder;
    this.search.setAttribute("aria-label", `Search ${this.tab}`);
  }

  private drawTabs() {
    const live: [Tab, string][] = [
      ["words", "Words"],
      ["snippets", "Snippets"],
    ];
    fill(
      this.tabs,
      ...live.map(([tab, label]) => {
        const on = this.tab === tab;
        const made = el("button", { type: "button", class: on ? "on" : undefined, role: "tab", "aria-selected": on ? "true" : "false" }, label);
        made.addEventListener("click", () => this.pick(tab));
        return made;
      }),
    );
  }

  private drawTable() {
    const words = this.tab === "words";
    const head = words
      ? el("div", { class: "writing-row writing-columns words", role: "presentation" }, el("span", {}, "Word"), el("span", {}, "Utter heard"), el("span", {}, "From"), el("span", { class: "num" }, "Used"), el("span", {}))
      : el("div", { class: "writing-row writing-columns snippets", role: "presentation" }, el("span", {}, "You say"), el("span", {}, "Utter pastes"), el("span", {}));
    this.table.setAttribute("aria-label", words ? "Words" : "Snippets");
    fill(this.table, head, ...(words ? this.wordRows() : this.snippetRows()));
    if (this.at !== null && this.at < this.rows().length) this.table.setAttribute("aria-activedescendant", `writing-${this.tab}-${this.at}`);
    else this.table.removeAttribute("aria-activedescendant");
  }

  /** A line in place of the rows: why the list could not be read, or that it is empty. */
  private empty(none: string, noMatch: string): Child[] | null {
    if (this.problem) {
      const again = el("button", { type: "button", class: "link-button" }, "Try again");
      again.addEventListener("click", () => void this.load());
      return [el("p", { class: "writing-empty problem" }, `Couldn’t read your words (${this.problem.replace(/\.$/, "")}). `, again)];
    }
    if (!this.dictionary) return [];
    if (this.rows().length > 0) return null;
    return [el("p", { class: "writing-empty" }, this.query ? noMatch : none)];
  }

  private wordRows(): Child[] {
    const empty = this.empty(`None yet. Add a name or a term Utter should spell your way, or copy a list and press ${MOD}V here.`, "No word matches.");
    if (empty) return empty;
    return (this.dictionary?.words ?? []).map((word, index) =>
      this.row(word, index, "words", [
        el("span", { class: "writing-key" }, wordShown(word)),
        el("span", { class: "writing-sub" }, heardShown(word).first, heardShown(word).more > 0 ? el("span", { class: "writing-more" }, `+${heardShown(word).more} more`) : null),
        el("span", { class: "writing-sub" }, addedShown(word)),
        el("span", { class: word.useCount === 0 ? "writing-sub num writing-none" : "writing-sub num" }, usedShown(word)),
      ]),
    );
  }

  private snippetRows(): Child[] {
    const empty = this.empty("None yet. Add a phrase you say, and the text it pastes.", "No snippet matches.");
    if (empty) return empty;
    return (this.dictionary?.snippets ?? []).map((snippet, index) => {
      const { first, more } = snippetPreview(snippet.payload);
      return this.row(snippet, index, "snippets", [
        el("span", { class: "writing-key" }, snippet.command),
        el("span", { class: "writing-sub" }, first, more > 0 ? el("span", { class: "writing-more" }, `+${more} more ${more === 1 ? "line" : "lines"}`) : null),
      ]);
    });
  }

  /** A row of the table, its Edit and Delete at the end. */
  private row(item: Word | SnippetInfo, index: number, kind: Tab, cells: Child[]): HTMLElement {
    const name = "word" in item ? item.word : item.command;
    const editButton = el("button", { type: "button", class: "writing-icon", "aria-label": `Edit ${name}`, ...tip("Edit") }, icon([PEN]));
    const deleteButton = el("button", { type: "button", class: "writing-icon", "aria-label": `Delete ${name}`, ...tip("Delete") }, icon([TRASH]));
    editButton.addEventListener("click", () => this.edit(item));
    deleteButton.addEventListener("click", () => this.remove(item));
    const on = this.at === index;
    const made = el(
      "div",
      { class: `writing-row ${kind}${on ? " on" : ""}`, role: "option", id: `writing-${kind}-${index}`, "aria-selected": on ? "true" : "false", "aria-label": name },
      ...cells,
      el("span", { class: "writing-acts" }, editButton, deleteButton),
    );
    // A click selects the row, which shows its Edit and Delete; a double click edits it.
    made.addEventListener("click", (event) => {
      if (event.target instanceof Element && event.target.closest("button")) return;
      if (this.at === index) return;
      this.at = index;
      this.drawTable();
    });
    made.addEventListener("dblclick", () => this.edit(item));
    return made;
  }
}

function isField(element: Element | null): boolean {
  return element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement || element instanceof HTMLSelectElement;
}
