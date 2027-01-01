/**
 * Settings: one page under the window's top bar, which stays (the tabs, Search, the gear lit):
 * every section one under another (General, Dictation, AI & Models, Meetings, Connections, then
 * Writing, the words and snippets page of `words.ts` as it is), and over them a line of tabs
 * listing them, which scrolls to one and marks the one being read. ⌘K finds a single setting. The page
 * left stays under it, as it was, for a tab or Escape to return to. The checks Utter runs are a
 * click away under the line, what failed first at the page's top with what sees to it. Every
 * change is the `config.set` that `utter config set` sends, so the settings stay in one place,
 * with Utter their only writer.
 */
import {
  SYSTEM_MICROPHONE,
  type AgentLink,
  type CalendarAccount,
  type Check_Serialize as Check,
  type ConfigSet_Serialize as ConfigSet,
  type KeyCaptured_Serialize as KeyCaptured,
  type KeyDone,
  type Login,
  type Mic_Serialize as Mic,
  type Model_Serialize as Model,
  type ModelsCatalog_Serialize as ModelsCatalog,
  type ModelSuggestion,
  type PullProgress,
  type SettingChoices_Serialize as SettingChoices,
  type NewVersion,
} from "../bindings";
import { ask } from "./ask";
import {
  AGENTS,
  API_KEY,
  CALENDARS,
  LOGIN,
  advancedLine,
  byKey,
  calendarRow,
  check,
  choiceLabel,
  cleanupModelChoices,
  cleanupModelInUse,
  cleanupModels,
  fraction,
  THIS_COMPUTER,
  micAway,
  micChoices,
  micInUse,
  micValue,
  shownGroups,
  startDelayChoices,
  suggestionLine,
  updateLine,
  text,
  type Choice,
  type SettingRow,
} from "./choices";
import type { SettingEntry } from "./cmdk";
import { segmented } from "./controls";
import { button as plainButton, el, fill, keepFocus, type Child } from "./el";
import { setTip } from "./tip";
import { keyLabel } from "./key-label";
import { shortModel } from "./dictations";
import { confirmDialog } from "./meeting-delete";
import { openModelSheet, pickModelFile } from "./model-sheet";
import type { Page } from "./page";
import { pageHead } from "./page-head";
import { addedDeleteLine, deleteLine, downloadAction, fetchedLine, modelGroups, modelLine, modelStatus, modelsOnDisk, size, type ModelRow } from "./models";
import { sectionRead } from "./settings-part";

/** Windows, where Accessibility is not asked for. */
const WINDOWS = navigator.userAgent.includes("Windows");

/** The key that keeps what was pressed: Return on a Mac keyboard, Enter on a PC's. */
const ENTER = WINDOWS ? "Enter" : "Return";

/** The list's choice that records keys pressed instead. */
const OTHER_KEYS = "\u0000other";

/** The permissions a button asks for, by the check's name. On a PC the calendars are signed in to
 * under Connections instead. */
const PERMISSIONS = WINDOWS ? ["microphone access"] : ["microphone access", "accessibility", "calendars"];

/** What the page shows, read from Utter each time it is shown, the window comes forward, or a
 * change is made. */
interface PageData {
  checks: Check[];
  settings: Map<string, unknown>;
  choices: Map<string, SettingChoices>;
  /** The speech model that suits this computer (`models.suggest`); `null` when Utter did not
   * say. */
  suggestion: ModelSuggestion | null;
  mics: Mic[];
  cleanupModels: Model[];
  /** Every model `models.list` gives, for the models under AI & Models. */
  models: Model[];
  /** When the published cleanup list was fetched, the cleanup models added, and what they can
   * run on (`models.catalog`); `null` when Utter did not say. */
  catalog: ModelsCatalog | null;
  agents: AgentLink[];
  /** Google Calendar and Outlook on a PC (`calendar.accounts`); none on a Mac. */
  calendars: CalendarAccount[];
  /** Whether the cloud provider's API key is saved; `null` when cleanup is not in the cloud or
   * the key store did not say. */
  keySaved: boolean | null;
  /** Launch at login: `on`, `off`, `needs approval` or `unavailable`. */
  login: string;
  /** This version and the newer one that is out (`update.status`); `null` when Utter did not
   * say. */
  update: NewVersion | null;
}

/** A model downloading from AI & Models' tables, how far it has come, and whether Stop was
 * pressed and its answer is awaited. */
type Pull = { id: string; progress: PullProgress | null; stopping: boolean } | null;

/** Keys being recorded for a shortcut setting, and those held so far. */
type Capture = { key: string; shown: string | null } | null;

/** What to say of the last change, when it did not simply work: `about` a check, and on the `row`
 * it is about, when it is one: a setting's key, `MODELS` for the models' heading, or
 * `modelPlace` for one model. `unread` when Utter could not be asked for the settings. */
type Message = { text: string; problem: boolean; about?: string; row?: string; unread?: boolean } | null;

/** The models' heading, and one model's row, as a message's place. */
const MODELS = "models";
const modelPlace = (id: string) => `model:${id}`;

/** A section in the line on the right: its id, its name, what it is for, and the settings groups
 * it shows. */
interface Section {
  id: SectionId;
  title: string;
  purpose: string;
  /** The `SETTING_GROUPS` titles whose settings it holds. */
  groups: string[];
}

export type SectionId = "general" | "dictation" | "writing" | "ai" | "meetings" | "connections";

/** The sections in the page's order: Writing, a long list rather than settings, last. */
const SECTIONS: Section[] = [
  { id: "general", title: "General", purpose: "Starting Utter, how it looks, and what it keeps.", groups: ["Startup", "Updates", "Appearance", "Storage"] },
  {
    id: "dictation",
    title: "Dictation",
    purpose: "The key you hold, the microphone, and how your words are written.",
    groups: ["Speech", "Keys", "Microphone", "Writing"],
  },
  {
    id: "ai",
    title: "AI & Models",
    purpose: "The model that tidies your dictations, and every model kept on this computer.",
    groups: ["Dictation cleanup"],
  },
  {
    id: "meetings",
    title: "Meetings",
    purpose: "Recording calls, and turning them into transcripts and summaries.",
    groups: ["Recording", "Transcripts", "Summaries and tasks"],
  },
  { id: "connections", title: "Connections", purpose: "Apps that work with Utter.", groups: ["AI apps", "Calendars"] },
  // The words and snippets page itself, not settings rows.
  { id: "writing", title: "Writing", purpose: "Names and terms Utter should get right, and phrases it types for you.", groups: [] },
];

/** What Settings asks of the window it covers. */
export interface Behind {
  /** Settings opened or closed: the top bar lights the gear, or the page's tab, again. */
  changed(open: boolean): void;
  /** The Writing page, shown as the last section, and listed as Settings opens. */
  writing: Page & { load(): Promise<void> };
}

/** Every section and the rows it shows with the settings as they are now, for ⌘K: a section
 * by its title and purpose, a row by its name and line (its group's purpose, or its group's
 * title, for a row with none). */
export async function settingsIndex(): Promise<SettingEntry[]> {
  const answer = await ask<ConfigSet[]>({ cmd: "config.get" });
  const groups = shownGroups(answer.ok ? byKey(answer.data) : new Map<string, unknown>());
  return SECTIONS.flatMap((section) => [
    { section: section.id, sectionTitle: section.title, label: null, sub: section.purpose },
    ...groups
      .filter((group) => section.groups.includes(group.title))
      .flatMap((group) => group.rows.map((row) => ({ section: section.id, sectionTitle: section.title, label: row.label, sub: row.sub ?? group.purpose ?? group.title }))),
  ]);
}

/** Settings' keys, for the keys sheet. */
export const SETTINGS_KEYS: [string, string][] = [["esc", "back to the page left"]];

/** The settings page over the window, open or not. */
export class Settings {
  readonly root = el("div", {
    class: "settings",
    role: "region",
    "aria-label": "Settings",
    tabindex: "-1",
    hidden: true,
  });

  private known: PageData | null = null;
  private pulling: Pull = null;
  /** Whether Reload is fetching the published cleanup list. */
  private reloading = false;
  private capturing: Capture = null;
  private message: Message = null;
  /** Whether the last draw put the message under its row, not at the column's top. */
  private messageOnRow = false;
  /** Whether the Claude plan model is being typed (Other…). */
  private claudeOther = false;
  /** What was typed there when it was refused, to be mended rather than typed again. */
  private claudeTyped: string | null = null;
  private asking = false;
  private askAgain = false;
  /** The section being read: the last whose title is scrolled to the page's top. */
  private shown: SectionId = "general";
  /** The section to scroll to once drawn (Settings opened on one), else null. */
  private goTo: SectionId | null = null;
  /** The section gone to by name and where that left the page, which it is marked at until the
   * page is scrolled: one near the end may not come to the top. */
  private wentTo: { section: SectionId; top: number } | null = null;
  /** Whether every check is listed over the section; the ones that fail always are. */
  private checksOpen = false;
  /** The row to scroll to and light once drawn (⌘K's pick), by its name. */
  private reveal: string | null = null;
  /** The sections whose Advanced rows are open, until Settings is opened again. */
  private readonly unfolded = new Set<SectionId>();
  /** The calendar whose sign-in waits for the browser (`calendar.connect`), by its provider. */
  private signingIn: string | null = null;

  constructor(private readonly behind: Behind) {
    this.draw();
  }

  get open(): boolean {
    return !this.root.hidden;
  }

  /** Whether the Writing section is being read, whose page then has the keys. */
  get onWriting(): boolean {
    return this.open && this.shown === "writing";
  }

  /** Marks `section` as the one being read, telling the Writing page when it comes to be read
   * or stops being read. */
  private showSection(section: SectionId) {
    const was = this.onWriting;
    this.shown = section;
    if (was && !this.onWriting) this.behind.writing.hidden();
    if (!was && this.onWriting) this.behind.writing.shown();
  }

  /** Opens at `section`'s title, the page's top when none is named, at the row named `row` when
   * one is; the page has the keys, so Escape and Writing's own keys work at once. */
  show(section?: SectionId, row: string | null = null) {
    this.reveal = row;
    this.goTo = section && section !== "general" ? section : null;
    this.checksOpen = false;
    this.unfolded.clear();
    this.message = null;
    this.toTop();
    this.root.hidden = false;
    document.documentElement.classList.add("settings-open");
    this.behind.changed(true);
    this.draw();
    this.root.focus();
    void this.behind.writing.load();
    void this.refresh();
  }

  /** Back to the page left, as it was. */
  close() {
    if (this.onWriting) this.behind.writing.hidden();
    this.shown = "general";
    this.root.hidden = true;
    document.documentElement.classList.remove("settings-open");
    this.stopCapture();
    this.behind.changed(false);
  }

  /** Gives the keys back when a shortcut being set is left: what is typed elsewhere is not it. */
  stopCapture() {
    if (!this.capturing) return;
    this.capturing = null;
    void ask({ cmd: "keys.capture_stop" });
    if (this.open) this.draw();
  }

  /** The window came forward: ask again, back from System Settings or a terminal. */
  focused() {
    if (!this.open) return;
    void this.refresh();
    if (this.onWriting) this.behind.writing.focused();
  }

  /** A key while Settings is open: the Writing section's own keys while it is read, with no
   * field taking them; Escape goes back. */
  key(event: KeyboardEvent) {
    // A button with the focus keeps Space and Enter, as on the other pages.
    const pressing = (event.key === " " || event.key === "Enter") && document.activeElement instanceof HTMLButtonElement;
    if (this.onWriting && !pressing && !isField(document.activeElement) && this.behind.writing.key(event)) {
      event.preventDefault();
      return;
    }
    if (event.key !== "Escape" || this.capturing) return;
    event.preventDefault();
    this.close();
  }

  /** Asks Utter for everything the page shows, then draws it. */
  async refresh() {
    if (this.asking) {
      this.askAgain = true;
      return;
    }
    this.asking = true;
    const [checks, settings, choices, suggestion, mics, login, models, catalog, agents, calendars, update] = await Promise.all([
      ask<Check[]>({ cmd: "doctor", args: { open: false } }),
      ask<ConfigSet[]>({ cmd: "config.get" }),
      ask<SettingChoices[]>({ cmd: "config.choices" }),
      ask<ModelSuggestion>({ cmd: "models.suggest" }),
      ask<Mic[]>({ cmd: "mics" }),
      ask<Login>({ cmd: "login.status" }),
      ask<Model[]>({ cmd: "models.list" }),
      ask<ModelsCatalog>({ cmd: "models.catalog" }),
      ask<AgentLink[]>({ cmd: "agents.list" }),
      WINDOWS ? ask<CalendarAccount[]>({ cmd: "calendar.accounts" }) : Promise.resolve({ ok: true as const, data: [] as CalendarAccount[] }),
      ask<NewVersion>({ cmd: "update.status" }),
    ]);
    const values = settings.ok ? byKey(settings.data) : new Map<string, unknown>();
    const provider = text(values.get("cloud_provider"));
    const saved =
      text(values.get("cleanup_engine")) === "cloud" && provider
        ? await ask<KeyDone>({ cmd: "key.status", args: { provider } })
        : null;
    this.asking = false;
    if (checks.ok && settings.ok) {
      this.known = {
        keySaved: saved?.ok ? saved.data.saved : null,
        checks: checks.data,
        settings: byKey(settings.data),
        choices: new Map((choices.ok ? choices.data : []).map((setting) => [setting.key, setting])),
        suggestion: suggestion.ok ? suggestion.data : null,
        mics: mics.ok ? mics.data : [],
        cleanupModels: models.ok ? cleanupModels(models.data) : [],
        models: models.ok ? models.data : [],
        catalog: catalog.ok ? catalog.data : null,
        agents: agents.ok ? agents.data : [],
        calendars: calendars.ok ? calendars.data : [],
        login: login.ok ? login.data.state : "unavailable",
        update: update.ok ? update.data : null,
      };
      // What Allow said goes once that permission is granted.
      const about = this.message?.about;
      if (this.message?.unread || (about && check(checks.data, about)?.ok)) this.message = null;
    } else {
      for (const answer of [checks, settings]) {
        if (!answer.ok) this.message = { text: answer.error, problem: true, unread: true };
      }
    }
    this.draw();
    if (this.askAgain) {
      this.askAgain = false;
      void this.refresh();
    }
  }

  /** Sets one setting as `utter config set` does, then asks again. A shorter keeping period
   * deletes at once, so it asks first. A failure shows under the setting's row. */
  private async set(key: string, value: string) {
    const asked = shortening(key, text(this.known?.settings.get(key)), value);
    if (asked) {
      // The row shows what is kept until the dialog is answered.
      this.draw();
      confirmDialog(
        {
          ...asked,
          run: async () => {
            const answer = await ask<ConfigSet>({ cmd: "config.set", args: { key, value } });
            return answer.ok ? { ok: true as const, data: "" } : answer;
          },
        },
        () => {
          this.message = null;
          void this.refresh();
        },
      );
      return;
    }
    const answer = await ask<ConfigSet>({ cmd: "config.set", args: { key, value } });
    this.message = answer.ok ? null : { text: answer.error, problem: true, row: key };
    await this.refresh();
  }

  /** Asks for one permission, or opens its page in System Settings once it was refused. */
  private async allow(name: string) {
    const answer = await ask<Check[]>({ cmd: "doctor", args: { open: true, only: name } });
    const asked = answer.ok ? check(answer.data, name) : undefined;
    if (!answer.ok) this.message = { text: answer.error, problem: true };
    else if (asked && !asked.ok) this.message = { text: `${capital(asked.detail)}.`, problem: false, about: name };
    await this.refresh();
  }

  /** Downloads one model as `utter models pull` does, its progress shown on its row; a failure is
   * said at `place`, where Download was pressed. */
  private async pull(model: Model, place = modelPlace(model.id)) {
    const job: Pull = { id: model.id, progress: null, stopping: false };
    this.pulling = job;
    this.message = null;
    this.draw();
    const answer = await ask<Model | null, PullProgress>({ cmd: "models.pull", args: { id: model.id } }, (progress) => {
      job.progress = progress;
      this.drawProgress(model, job);
    });
    this.pulling = null;
    this.message = answer.ok ? null : { text: answer.error, problem: true, row: place };
    await this.refresh();
  }

  /** Moves the download's bar on, leaving the rest of the page and what is typed in it as it is. */
  private drawProgress(model: Model, job: NonNullable<Pull>) {
    this.root.querySelector(".model-table .progress")?.replaceWith(this.progress(model, job));
  }

  private progress(model: Model, job: NonNullable<Pull>): HTMLElement {
    const done = job.progress ? fraction(job.progress.done_mb, job.progress.total_mb) : 0;
    const bar = el("i");
    bar.style.width = `${done * 100}%`;
    return el(
      "span",
      { class: "progress" },
      el("span", { class: "bar", role: "progressbar", "aria-label": `Downloading ${model.label}`, "aria-valuenow": String(Math.round(done * 100)), "aria-valuemin": "0", "aria-valuemax": "100" }, bar),
      `${Math.round(done * 100)}% of ${size(model.size_mb)}`,
    );
  }

  /** Stops the download running: the app deletes what it downloaded, and the download's own
   * answer then brings the row back to Download. */
  private async stopPull(job: NonNullable<Pull>) {
    job.stopping = true;
    this.draw();
    const answer = await ask<boolean>({ cmd: "models.stop", args: { id: job.id } });
    if (!answer.ok) {
      job.stopping = false;
      this.message = { text: answer.error, problem: true, row: modelPlace(job.id) };
      this.draw();
    }
  }

  /** Fetches the published cleanup list again and looks for copies in the models folder. */
  private async reload() {
    this.reloading = true;
    this.message = null;
    this.draw();
    const answer = await ask<ModelsCatalog>({ cmd: "models.reload" });
    this.reloading = false;
    if (!answer.ok) this.message = { text: answer.error, problem: true, row: MODELS };
    await this.refresh();
  }

  /** Add model…: the OS's file picker first, then the sheet for the file picked. */
  private async addModel(catalog: ModelsCatalog) {
    const path = await pickModelFile();
    if (!path) return;
    openModelSheet({ add: path }, catalog, () => {
      this.message = null;
      void this.refresh();
    });
  }

  /** Takes a model the person added out of Utter, after asking whether its file goes too. */
  private forget(model: Model) {
    const forget = (deleteFiles: boolean) => async () => {
      const answer = await ask<null>({ cmd: "models.forget", args: { id: model.id, delete_files: deleteFiles } });
      return answer.ok ? { ok: true as const, data: "" } : answer;
    };
    confirmDialog(
      {
        title: `Delete ${model.label}?`,
        what: addedDeleteLine(model),
        goLabel: "Delete file too",
        run: forget(true),
        keep: { label: "Remove from Utter", run: forget(false) },
      },
      () => {
        this.message = null;
        void this.refresh();
      },
    );
  }

  /** Deletes one model's files as `utter models rm` does, once the small dialog is answered. */
  private remove(model: Model) {
    confirmDialog(
      {
        title: `Delete ${model.label}?`,
        what: deleteLine(model),
        run: async () => {
          const answer = await ask<Model | null>({ cmd: "models.rm", args: { id: model.id } });
          return answer.ok ? { ok: true, data: "" } : answer;
        },
      },
      () => {
        this.message = null;
        void this.refresh();
      },
    );
  }

  /** Records keys for a shortcut with Utter's own keyboard hook, as `utter keys capture` does. */
  private async capture(key: string) {
    const job: Capture = { key, shown: null };
    this.capturing = job;
    this.message = null;
    this.draw();
    const answer = await ask<KeyCaptured, KeyCaptured>({ cmd: "keys.capture" }, (held) => {
      if (this.capturing !== job) return;
      job.shown = held.shown;
      this.draw();
    });
    // Left meanwhile: nothing it heard is kept.
    if (this.capturing !== job) return;
    this.capturing = null;
    if (!answer.ok) this.message = { text: answer.error, problem: true, row: key };
    else if (answer.data.name) return this.set(key, answer.data.name);
    else if (answer.data.shown) {
      this.message = { text: `${answer.data.shown} cannot be kept as a shortcut.`, problem: true, row: key };
    }
    this.draw();
  }

  private async login(on: boolean) {
    const answer = await ask<Login>({ cmd: "login.set", args: { on } });
    this.message = answer.ok ? null : { text: answer.error, problem: true, row: LOGIN };
    await this.refresh();
  }

  /** Connects the agent `name`, and only it, to Utter. */
  private async connect(name: string) {
    const answer = await ask<string>({ cmd: "agents.connect", args: { name } });
    this.message = { text: answer.ok ? answer.data : answer.error, problem: !answer.ok, row: AGENTS };
    await this.refresh();
  }

  /** Takes Utter out of the agent `name`'s servers; Connect puts it back. */
  private async disconnect(name: string) {
    const answer = await ask<string>({ cmd: "agents.disconnect", args: { name } });
    this.message = { text: answer.ok ? answer.data : answer.error, problem: !answer.ok, row: AGENTS };
    await this.refresh();
  }

  /** Signs in to a calendar in the browser; its row says it waits until the browser comes back. */
  private async connectCalendar(provider: string) {
    this.signingIn = provider;
    this.message = null;
    this.draw();
    const answer = await ask<CalendarAccount>({ cmd: "calendar.connect", args: { provider } });
    if (this.signingIn === provider) this.signingIn = null;
    // A sign-in stopped by Cancel says nothing more.
    const cancelled = !answer.ok && answer.error === "Sign-in was cancelled.";
    this.message = answer.ok || cancelled ? null : { text: answer.error, problem: true, row: CALENDARS };
    await this.refresh();
  }

  /** Forgets a calendar's sign-in, or stops the one waiting for the browser. */
  private async disconnectCalendar(provider: string) {
    if (this.signingIn === provider) this.signingIn = null;
    const answer = await ask<CalendarAccount>({ cmd: "calendar.disconnect", args: { provider } });
    this.message = answer.ok ? null : { text: answer.error, problem: true, row: CALENDARS };
    await this.refresh();
  }

  /** The line's click: the section's title to the page's top. */
  private pick(id: SectionId) {
    this.goToSection(id);
    this.markPart();
  }

  /** Scrolls `id`'s title to the page's top, or as near as the page goes. */
  private goToSection(id: SectionId) {
    this.root.querySelector(`#settings-${id}`)?.scrollIntoView({ block: "start" });
    this.stayOn(id);
  }

  /** Marks `id` where the page is now, until it is scrolled. */
  private stayOn(id: SectionId) {
    this.wentTo = { section: id, top: this.root.querySelector(".settings-pane")?.scrollTop ?? 0 };
  }

  /** Scrolls to the row `reveal` names and lights it a moment; a row hidden by another setting
   * leaves the section at its top. */
  private revealRow() {
    const wanted = this.reveal;
    this.reveal = null;
    if (!wanted) return;
    const found = [...this.root.querySelectorAll(".row")].find((row) => row.querySelector(".title")?.textContent?.startsWith(wanted));
    if (!found) return;
    found.scrollIntoView({ block: "center" });
    const section = found.closest(".settings-section");
    if (section) this.stayOn(section.id.slice("settings-".length) as SectionId);
    found.classList.add("found");
    window.setTimeout(() => found.classList.remove("found"), 1600);
  }

  /** Settings opened again: its top, not where it was left. */
  private toTop() {
    const pane = this.root.querySelector(".settings-pane");
    if (pane) pane.scrollTop = 0;
    this.wentTo = null;
  }

  // The page is drawn anew on every change, refresh and download tick: the keys stay on the
  // control they were on.
  private draw() {
    keepFocus(() => this.drawPage());
  }

  private drawPage() {
    const known = this.known;
    // A redraw keeps the page where it was scrolled to.
    const scrolled = this.root.querySelector(".settings-pane")?.scrollTop ?? 0;
    const along = this.root.querySelector(".settings-parts")?.scrollLeft ?? 0;
    this.messageOnRow = false;
    const sections = this.pane();
    const column = el("div", { class: "settings-column" }, this.messageOnRow ? null : this.messageLine(), ...sections);
    fill(this.root, el("div", { class: "frame-main" }, this.top(known), el("section", { class: "settings-pane" }, column)));
    const tabs = this.root.querySelector(".settings-parts");
    if (tabs) tabs.scrollLeft = along;
    const pane = this.root.querySelector(".settings-pane");
    if (pane) {
      pane.scrollTop = scrolled;
      pane.addEventListener("scroll", () => this.markPart(), { passive: true });
    }
    // Opened on a section: its title at the page's top, once its rows are there to scroll past.
    if (known && this.goTo) {
      this.goToSection(this.goTo);
      this.goTo = null;
    }
    if (known) this.revealRow();
    this.markPart();
  }

  /** The page: the checks that fail (every check when open), then every section, its title and
   * purpose over its settings; Writing, last, is its page as it is. */
  private pane(): Child[] {
    const known = this.known;
    // Not read, and why is said over this: ask again rather than wait for nothing.
    if (!known && this.message) return [el("p", { class: "settings-reading" }, plainButton("Try again", () => void this.refresh()))];
    if (!known) return [el("p", { class: "dim settings-reading" }, "Reading your settings…")];
    return [
      this.checks(known),
      ...SECTIONS.map((section) =>
        el(
          "section",
          { class: "settings-section", id: `settings-${section.id}`, "aria-label": section.title },
          ...(section.id === "writing"
            ? [this.behind.writing.root]
            : [pageHead(section.title, section.purpose), el("div", { class: "settings-rows" }, ...this.rows(known, section)), ...this.advanced(known, section), ...(section.id === "ai" ? this.models(known) : [])]),
        ),
      ),
    ];
  }

  /** Over what scrolls: the page's name, how many checks fail and "Show every check"
   * while any does, which lists them over the page, and the sections as tabs: a click scrolls to
   * one, and the one being read is marked. The version is in the menu bar's menu, not here. */
  private top(known: PageData | null): HTMLElement {
    const failing = known ? known.checks.filter((found) => !found.ok).length : 0;
    let health: string | null = null;
    if (known && failing > 0) health = failing === 1 ? "1 check fails" : `${failing} checks fail`;
    return el(
      "header",
      { class: "settings-top" },
      el(
        "div",
        { class: "settings-say" },
        el("h1", { class: "day-title" }, "Settings", health ? " " : null, health ? el("span", { class: "day-second" }, health) : null),
        failing > 0 ? this.checksButton() : null,
      ),
      el(
        "nav",
        { class: "settings-parts", "aria-label": "Settings sections" },
        ...SECTIONS.map((section) => {
          const badge = known && section.id === "connections" ? waiting(known) : 0;
          const part = el(
            "button",
            { type: "button", class: "settings-part", "data-section": section.id },
            section.title,
            badge > 0 ? el("span", { class: "settings-badge", "aria-label": `${badge} to connect` }, String(badge)) : null,
          );
          part.addEventListener("click", () => this.pick(section.id));
          return part;
        }),
      ),
    );
  }

  /** Lists every check over the page, or folds them away. */
  private checksButton(): HTMLElement {
    const button = el(
      "button",
      { type: "button", class: "settings-health", "aria-expanded": this.checksOpen ? "true" : "false" },
      el("span", { class: "settings-health-dot", "aria-hidden": "true" }),
      this.checksOpen ? "Hide the checks" : "Show every check",
      glyph(CHEVRON, this.checksOpen ? "icon small open" : "icon small"),
    );
    button.addEventListener("click", () => {
      this.checksOpen = !this.checksOpen;
      this.draw();
      this.toTop();
    });
    return button;
  }

  /** Marks the section being read: the one gone to by name until the page is scrolled, else by how
   * far it is (`sectionRead`), a title near the page's top counting as at it. */
  private markPart() {
    const pane = this.root.querySelector<HTMLElement>(".settings-pane");
    const sections = [...this.root.querySelectorAll<HTMLElement>(".settings-section")];
    if (!pane || sections.length === 0) return;
    if (this.wentTo && Math.abs(pane.scrollTop - this.wentTo.top) > 1) this.wentTo = null;
    const from = pane.getBoundingClientRect().top + 80 - pane.scrollTop;
    const titles = sections.map((section) => section.getBoundingClientRect().top - from);
    const at = sectionRead(titles, pane.scrollTop, pane.scrollHeight - pane.clientHeight);
    const id = this.wentTo?.section ?? (sections[at].id.slice("settings-".length) as SectionId);
    this.showSection(id);
    for (const part of this.root.querySelectorAll<HTMLElement>(".settings-part")) {
      const on = part.dataset.section === id;
      part.classList.toggle("on", on);
      if (on) part.setAttribute("aria-current", "location");
      else part.removeAttribute("aria-current");
    }
  }

  /** A section's rows, each group's title and purpose over its own, less those under Advanced; a
   * group with no row left has no heading either. */
  private rows(known: PageData, section: Section): HTMLElement[] {
    const groups = shownGroups(known.settings).filter((shown) => section.groups.includes(shown.title));
    return groups.flatMap((shown) => {
      const rows = shown.rows.filter((row) => !row.advanced).flatMap((row) => this.drawnRow(known, row));
      if (rows.length === 0) return [];
      const head = el(
        "div",
        { class: "settings-subhead settings-group-head" },
        el("div", { role: "heading", "aria-level": "4" }, shown.title),
        shown.purpose ? el("div", { class: "settings-subpurpose" }, shown.purpose) : null,
      );
      return [head, ...rows];
    });
  }

  /** A row of a section, or the rows of one that lists several apps. */
  private drawnRow(known: PageData, row: SettingRow): HTMLElement[] {
    if (row.key === LOGIN) return known.login === "unavailable" ? [] : [this.sayOn(this.startAtLogin(known, row.sub ?? null), LOGIN)];
    if (row.key === AGENTS) {
      const agents = this.agentRows(known);
      const line = this.lineFor(AGENTS);
      return line ? [...agents, line] : agents;
    }
    if (row.key === CALENDARS) {
      const calendars = this.calendarRows(known);
      const line = this.lineFor(CALENDARS);
      return line ? [...calendars, line] : calendars;
    }
    const made = this.settingRow(known, row.key, row.label, row.sub ?? null);
    if (row.key === "meeting_summary" && known.settings.get(row.key) === "claude-plan") made.querySelector(".what")?.append(this.claudeFallback(known));
    return [this.sayOn(made, row.key)];
  }

  /** A section's rarely changed settings behind one line at its end: open once pressed, when ⌘K
   * picks one of them, or while one has something to say. Nothing for a section with none. */
  private advanced(known: PageData, section: Section): HTMLElement[] {
    const rows = shownGroups(known.settings)
      .filter((group) => section.groups.includes(group.title))
      .flatMap((group) => group.rows.filter((row) => row.advanced));
    if (rows.length === 0) return [];
    if (rows.some((row) => row.label === this.reveal || row.key === this.message?.row)) this.unfolded.add(section.id);
    const open = this.unfolded.has(section.id);
    const line = el(
      "button",
      { type: "button", class: "fold-line", "aria-expanded": open ? "true" : "false" },
      glyph(FOLD),
      el("span", {}, "Advanced ", el("small", {}, advancedLine(rows, known.settings, known.choices))),
    );
    line.addEventListener("click", () => {
      if (open) this.unfolded.delete(section.id);
      else this.unfolded.add(section.id);
      this.draw();
    });
    return open ? [line, el("div", { class: "settings-rows" }, ...rows.flatMap((row) => this.drawnRow(known, row)))] : [line];
  }

  /** The message when it is about `place`, which then shows it, not the column's top. */
  private lineFor(place: string): HTMLElement | null {
    if (this.message?.row !== place) return null;
    this.messageOnRow = true;
    return this.messageLine();
  }

  /** `row` with the message under its words when it is about `place`: a change that failed says
   * so where it was made. */
  private sayOn(row: HTMLElement, place: string): HTMLElement {
    const line = this.lineFor(place);
    if (line) row.querySelector(".what")?.append(line);
    return row;
  }

  /** The models under AI & Models: their heading with the disk they take, when the published
   * list was fetched and Reload; then each kind under its name in a table of its own, Add
   * model… by the cleanup models, the only kind one can add to. */
  private models(known: PageData): HTMLElement[] {
    const catalog = known.catalog;
    const busy = this.pulling !== null;
    const reload = iconButton(RELOAD, this.reloading ? "Reloading the model list" : "Reload the model list", () => void this.reload());
    setTip(reload, "Reload: fetch the published list and look in the models folder");
    reload.disabled = this.reloading || busy;
    const line = this.reloading
      ? "Fetching the published list…"
      : `${size(modelsOnDisk(known.models))} on ${THIS_COMPUTER.replace("This", "this")} · ${fetchedLine(catalog?.fetched_ms)}`;
    const head = el("div", { class: "settings-subhead settings-models-head" }, el("span", { class: "grow" }, "Models"), el("span", { class: "settings-total" }, line), reload);
    const kinds = modelGroups(known.models, known.settings).flatMap((group) => {
      let add: HTMLElement | null = null;
      if (group.title === "Dictation cleanup") {
        add = plainButton("Add model…", () => {
          if (catalog) void this.addModel(catalog);
        });
        (add as HTMLButtonElement).disabled = catalog === null || busy;
      }
      return [
        el(
          "div",
          { class: "model-kind" },
          el("div", { class: "what" }, el("div", { class: "title" }, group.title), el("div", { class: "detail" }, group.about)),
          add,
        ),
        el(
          "div",
          { class: "model-card" },
          el(
            "table",
            { class: "model-table", "aria-label": group.title },
            el("tbody", {}, ...group.rows.map((row) => this.modelRow(row, catalog))),
          ),
        ),
      ];
    });
    const refused = this.lineFor(MODELS);
    return refused ? [head, refused, ...kinds] : [head, ...kinds];
  }

  /** A model's row: its name, "Added by you" when so, and its line; its size; whether it is in
   * use, on this computer or not downloaded, or its download's progress; then its icon buttons
   * in fixed places: download (stop while it downloads), edit (one added), delete. One download
   * at a time, and nothing is deleted meanwhile. */
  private modelRow(row: ModelRow, catalog: ModelsCatalog | null): HTMLElement {
    const model = row.model;
    const job = this.pulling;
    const busy = job !== null || this.reloading;
    const added = catalog?.added.find((one) => one.id === model.id) ?? null;
    let status: HTMLElement;
    if (job?.id === model.id) {
      status = this.progress(model, job);
    } else {
      status = el("span", { class: row.inUse ? "in-use" : "" }, modelStatus(row));
    }
    const slot = () => el("span", { class: "icon-slot", "aria-hidden": "true" });
    let download: HTMLElement = slot();
    const action = downloadAction(model, job?.id ?? null);
    if (action === "stop" && job) {
      const button = iconButton(STOP, `Stop downloading ${model.label}`, () => void this.stopPull(job));
      setTip(button, "Stop, and delete what was downloaded");
      button.disabled = job.stopping;
      download = button;
    } else if (action === "download") {
      const button = iconButton(DOWNLOAD, `Download ${model.label}`, () => void this.pull(model));
      setTip(button, model.downloadable ? `Download, ${size(model.size_mb)}` : "Not published, so it can’t be downloaded");
      button.disabled = busy || !model.downloadable;
      download = button;
    } else if (action === "update") {
      const button = iconButton(DOWNLOAD, `Update ${model.label}`, () => void this.pull(model));
      setTip(button, `Update, ${size(model.size_mb)}. The one here works until then`);
      button.disabled = busy;
      download = button;
    }
    let edit: HTMLElement = slot();
    if (added && catalog) {
      const button = iconButton(PENCIL, `Edit ${model.label}`, () =>
        openModelSheet({ edit: added }, catalog, () => {
          this.message = null;
          void this.refresh();
        }),
      );
      setTip(button, "Edit");
      button.disabled = busy;
      edit = button;
    }
    let remove: HTMLElement = slot();
    if (model.installed) {
      const button = iconButton(TRASH, `Delete ${model.label}`, () => (added ? this.forget(model) : this.remove(model)));
      const kept = added ? (row.inUse ? row.kept : null) : row.kept;
      setTip(button, kept ?? "Delete");
      button.disabled = busy || kept !== null;
      remove = button;
    }
    return el(
      "tr",
      {},
      el(
        "td",
        {},
        el("div", { class: "title" }, el("span", { class: "name" }, shortModel(model.label)), added ? el("span", { class: "tag" }, "Added by you") : null),
        modelLine(model) ? el("div", { class: "detail" }, modelLine(model)) : null,
        this.lineFor(modelPlace(model.id)),
      ),
      el("td", { class: "num" }, size(model.size_mb)),
      el("td", { class: "status" }, status),
      el("td", { class: "acts" }, el("span", { class: "model-buttons" }, download, edit, remove)),
    );
  }

  /** The checks over the section, only when one fails: each that failed with what sees to it,
   * under every check with its dot in two columns when they are opened. */
  private checks(known: PageData): HTMLElement | null {
    const failed = known.checks.filter((found) => !found.ok);
    if (failed.length === 0) return null;
    return el(
      "div",
      { class: "settings-checks" },
      !this.checksOpen ? null : el(
        "div",
        { class: "settings-check-grid" },
        ...known.checks.map((found) =>
          el(
            "span",
            { class: "settings-check" },
            el("span", { class: found.ok ? "check-dot ok" : "check-dot failed", "aria-label": found.ok ? "passes" : "fails" }),
            capital(checkName(found.name)),
          ),
        ),
      ),
      el(
        "div",
        { class: "settings-failed" },
        ...failed.map((found) =>
          setting(
            capital(checkName(found.name)),
            capital(found.detail) + (found.hint ? ` · ${found.hint}` : ""),
            PERMISSIONS.includes(found.name) ? plainButton("Allow", () => void this.allow(found.name)) : el("span"),
          ),
        ),
      ),
    );
  }

  /** The line said, at the column's top or under the row it is about. */
  private messageLine(): HTMLElement | null {
    if (!this.message) return null;
    return el(
      "p",
      { class: this.message.problem ? "said problem" : "said", role: this.message.problem ? "alert" : "status" },
      this.message.text,
    );
  }


  /** Claude Code and Claude Desktop: connected everywhere, in some folders, or not at all. */
  private agentRows(known: PageData): HTMLElement[] {
    if (known.agents.length === 0) return [setting("Claude", "Neither Claude Code nor Claude Desktop is on this computer.", el("span"))];
    return known.agents.map((agent) => {
      const detail =
        agent.link === "on"
          ? "Can read your meetings from any project."
          : agent.link === "some folders"
            ? "Utter can reach only some folders."
            : agent.link === "absent"
              ? "Not on this computer."
              : "Not connected. Lets Claude read your meetings.";
      const waits = agent.link === "off" || agent.link === "some folders";
      const act = waits
        ? plainButton(agent.link === "some folders" ? "Connect all" : "Connect", () => void this.connect(agent.name))
        : agent.link === "on"
          ? plainButton("Disconnect", () => void this.disconnect(agent.name))
          : el("span");
      return setting(agent.name, detail, act, waits ? "Needs a look" : undefined);
    });
  }

  /** Google Calendar and Outlook: connected, not connected, expired, or waiting for the browser. */
  private calendarRows(known: PageData): HTMLElement[] {
    return known.calendars.map((account) => {
      const row = calendarRow(account.state, this.signingIn === account.provider, account.provider);
      const act =
        row.button === "connect"
          ? plainButton("Connect", () => void this.connectCalendar(account.provider))
          : row.button === "disconnect" || row.button === "cancel"
            ? plainButton(row.button === "cancel" ? "Cancel" : "Disconnect", () => void this.disconnectCalendar(account.provider))
            : el("span");
      return setting(account.name, row.detail, act, row.look ? "Needs a look" : undefined);
    });
  }

  private startAtLogin(known: PageData, sub: string | null): HTMLElement {
    return setting(
      "Start Utter at login",
      known.login === "needs approval"
        ? WINDOWS
          ? "Turned off in Settings, under Apps, Startup; turn Utter on there."
          : "Waiting for you in System Settings, under General, Login Items."
        : sub,
      toggle("Start Utter at login", known.login !== "off", (on) => void this.login(on)),
    );
  }

  /** Opens the newer version's page in the browser; why not, when it did not, under the row. */
  private async openUpdate() {
    const answer = await ask<null>({ cmd: "update.open" });
    this.message = answer.ok ? null : { text: answer.error, problem: true, row: "check_for_updates" };
    this.draw();
  }

  /** One setting with its control: a switch for on and off, segments or a list for its choices,
   * or a field for a value typed. */
  private settingRow(known: PageData, key: string, label: string, sub: string | null): HTMLElement {
    const value = known.settings.get(key);
    switch (key) {
      case "shortcuts.hold":
      case "shortcuts.toggle":
      case "shortcuts.note":
        return this.shortcutRow(known, key, label, sub);
      case "microphone":
        return this.microphoneRow(known, label, sub);
      case API_KEY:
        return this.keyRow(known, label);
      case "check_for_updates": {
        const on = value === true;
        const row = setting(label, updateLine(known.update) ?? sub, toggle(label, on, (to) => void this.set(key, to ? "on" : "off")));
        if (known.update?.available) {
          const get = plainButton("Open download page", () => void this.openUpdate());
          row.querySelector(".what")?.append(el("div", { class: "detail" }, get));
        }
        return row;
      }
      case "start_delay_ms": {
        const ms = typeof value === "number" ? value : 0;
        return setting(label, sub, picker(label, startDelayChoices(ms), String(ms), (picked) => void this.set(key, picked)));
      }
      case "cleanup_fallback": {
        // None, this computer or the cloud, side by side as "Runs on" has them.
        const words = ["", "local", "cloud"].map((choice) => ({ value: choice, shown: choiceLabel(key, choice) }));
        return setting(label, sub, segmented(label, words, text(value), (picked) => void this.set(key, picked)));
      }
      case "claude_plan_model":
        return this.claudeModelRow(known, key, label, sub);
      case "language": {
        // Auto with a model that hears English only would quietly be English: say so, and offer
        // the model that hears both.
        const model = known.models.find((found) => found.purpose === "speech" && found.chosen);
        const auto = text(value) === "auto" || !text(value);
        if (auto && model && /English only/.test(model.detail)) {
          const both = known.models.find((found) => found.id === BOTH_LANGUAGES && found.installed);
          const line = `${model.label} hears English only, so Auto works as English.`;
          const row = this.choiceRow(known, key, label, both ? line : `${line} Download Nemotron 3.5 under AI & Models to hear Hindi too.`);
          if (both) {
            const swap = plainButton(`Use ${both.label}`, () => void this.set("model", both.id));
            row.querySelector(".what")?.append(el("div", { class: "detail" }, swap));
          }
          return row;
        }
        break;
      }
      case "cleanup_model": {
        const now = cleanupModelInUse(known.cleanupModels, text(value));
        return setting(label, sub, picker(label, cleanupModelChoices(known.cleanupModels, now), now, (picked) => void this.set(key, picked)));
      }
    }
    if (typeof value === "boolean") {
      return setting(label, sub, toggle(label, value, (on) => void this.set(key, on ? "on" : "off")));
    }
    return this.choiceRow(known, key, label, sub);
  }

  /** A setting picked from its choices, or typed when it has none. */
  private choiceRow(known: PageData, key: string, label: string, sub: string | null): HTMLElement {
    const value = known.settings.get(key);
    const rules = known.choices.get(key);
    const now = value === null || value === undefined ? "" : String(value);
    // With no speech model chosen yet, the line says which one suits this computer.
    const line = key === "model" && !now && known.suggestion ? suggestionLine(known.suggestion) : sub;
    if (rules?.choices) {
      // A speech model by its name, as Dictation names it, not its id.
      const named = (choice: string) => (SPEECH_MODELS.has(key) ? known.models.find((model) => model.id === choice)?.label : undefined);
      const listed = rules.choices.map((choice) => ({ value: choice, shown: named(choice) ?? choiceLabel(key, choice) }));
      // A choice of a few words reads best side by side.
      if (SEGMENTED.has(key) && rules.choices.includes(now)) {
        const words = listed.map((choice) => ({ ...choice, shown: capital(choice.shown) }));
        // The summary's writers, in order: Off, Gemma, an API key, the Claude plan.
        if (key === "meeting_summary") words.sort((a, b) => SUMMARY_ORDER.indexOf(a.value) - SUMMARY_ORDER.indexOf(b.value));
        // The themes in the order System, Light, Dark.
        if (key === "appearance") words.sort((a, b) => THEME_ORDER.indexOf(a.value) - THEME_ORDER.indexOf(b.value));
        const segments = segmented(label, words, now, (picked) => void this.set(key, picked));
        return setting(label, line, segments);
      }
      if (!rules.choices.includes(now)) listed.unshift({ value: now, shown: now || "none" });
      return setting(label, line, picker(label, listed, now, (picked) => void this.set(key, picked)));
    }
    const field = el("input", { type: "text", class: "typed", "aria-label": label, value: now, placeholder: rules?.takes ?? "", spellcheck: "false" });
    const save = () => {
      if (field.value.trim() !== now) void this.set(key, field.value.trim());
    };
    field.addEventListener("change", save);
    field.addEventListener("keydown", (event) => {
      if (event.key === "Enter") field.blur();
      if (event.key === "Escape") {
        event.stopPropagation();
        field.value = now;
        field.blur();
      }
    });
    return setting(label, line, field);
  }

  /** The Claude plan model: Claude Code's own names for its models, or Other… to type an id,
   * which is checked before it is kept. */
  private claudeModelRow(known: PageData, key: string, label: string, sub: string | null): HTMLElement {
    const now = text(known.settings.get(key));
    const typing = this.claudeOther || (now !== "" && !CLAUDE_MODELS.some(([id]) => id === now));
    if (typing) {
      const field = el("input", { type: "text", class: "typed", "aria-label": label, value: this.claudeTyped ?? now, placeholder: "claude-…", spellcheck: "false" });
      const save = () => {
        const typed = field.value.trim();
        this.claudeTyped = null;
        if (typed === now) return;
        if (typed && !/^claude-[a-z0-9.-]+$/.test(typed)) {
          this.message = { text: "That isn’t a Claude model id: they look like claude-sonnet-4-5.", problem: true, row: key };
          this.claudeTyped = typed;
          this.draw();
          return;
        }
        this.claudeOther = false;
        void this.set(key, typed);
      };
      field.addEventListener("change", save);
      field.addEventListener("keydown", (event) => {
        if (event.key === "Enter") field.blur();
        if (event.key === "Escape") {
          event.stopPropagation();
          this.claudeOther = false;
          this.claudeTyped = null;
          this.draw();
        }
      });
      return setting(label, sub, field);
    }
    const choices = [...CLAUDE_MODELS.map(([value, shown]) => ({ value, shown })), { value: OTHER_KEYS, shown: "Other…" }];
    return setting(
      label,
      sub,
      picker(label, choices, now || CLAUDE_MODELS[0][0], (picked) => {
        if (picked === OTHER_KEYS) {
          this.claudeOther = true;
          this.draw();
        } else void this.set(key, picked);
      }),
    );
  }

  /** The line under the summary model while Claude writes them: Gemma 4 E4B writes the summary when Claude cannot
   * be reached; when Gemma is not on this computer, that it is not, with Download. */
  private claudeFallback(known: PageData): HTMLElement {
    const gemma = known.models.find((model) => model.purpose === "meeting summary");
    const name = gemma?.label ?? "Gemma 4 E4B";
    const line = el("div", { class: "detail" }, `If Claude can’t be reached (offline, signed out, or at your plan’s limit), ${name} writes the summary.`);
    if (!gemma || gemma.installed) return line;
    if (this.pulling?.id === gemma.id) {
      line.append(` Downloading it…`);
      return line;
    }
    const download = el("button", { type: "button", class: "inline-link" }, `Download it (${size(gemma.size_mb)})`) as HTMLButtonElement;
    download.addEventListener("click", () => void this.pull(gemma, "meeting_summary"));
    download.disabled = this.pulling !== null;
    line.append(` It isn’t on ${THIS_COMPUTER.replace("This", "this")} yet, so for now there would be no summary. `, download);
    return line;
  }

  /** The cloud provider's API key: a field that hides what is typed, checked with the provider
   * and kept in the OS key store as `utter key set` does, and Delete once one is saved. The key
   * is never shown or kept in the page. */
  private keyRow(known: PageData, label: string): HTMLElement {
    const provider = text(known.settings.get("cloud_provider"));
    const saved = known.keySaved === true;
    const field = el("input", {
      type: "password",
      class: "typed",
      "aria-label": label,
      placeholder: saved ? "Paste a new key" : `Paste your ${provider} key`,
      autocomplete: "off",
      spellcheck: "false",
    });
    const save = async () => {
      const key = field.value.trim();
      field.value = "";
      if (!key) return;
      field.disabled = true;
      const answer = await ask({ cmd: "key.set", args: { provider, key } });
      this.message = answer.ok ? null : { text: answer.error, problem: true, row: API_KEY };
      await this.refresh();
    };
    field.addEventListener("change", () => void save());
    field.addEventListener("keydown", (event) => {
      if (event.key === "Enter") field.blur();
      if (event.key === "Escape") {
        event.stopPropagation();
        field.value = "";
        field.blur();
      }
    });
    const remove = plainButton("Delete", () =>
      confirmDialog(
        {
          title: `Delete the ${label}?`,
          what: `It goes from ${KEY_STORE}. You'll need to paste it again to use ${provider}.`,
          run: async () => {
            const answer = await ask({ cmd: "key.rm", args: { provider } });
            return answer.ok ? { ok: true as const, data: "" } : answer;
          },
        },
        () => {
          this.message = null;
          void this.refresh();
        },
      ),
    );
    const control = el("span", { class: "act" }, field, saved ? remove : null);
    return setting(label, saved ? `Saved in ${KEY_STORE}.` : `Checked with ${provider}, then kept in ${KEY_STORE}.`, control);
  }

  /** A shortcut: the key in effect, the keys offered for the hold key or Off for the others, or
   * Other… to press new ones. */
  private shortcutRow(known: PageData, key: string, label: string, sub: string | null): HTMLElement {
    if (this.capturing?.key === key) {
      const now = text(known.settings.get(key));
      return setting(
        label,
        null,
        el(
          "span",
          { class: "capturing" },
          this.capturing.shown
            ? `${this.capturing.shown}: ${ENTER} keeps it, Escape goes back`
            : `Press the keys, then ${ENTER}. Escape keeps ${now || "what there is"}.`,
        ),
      );
    }
    const now = text(known.settings.get(key));
    const offered = key === "shortcuts.hold" ? (known.choices.get(key)?.choices ?? []) : ["off"];
    const listed = offered.includes(now) || !now ? offered : [now, ...offered];
    const found = key === "shortcuts.hold" ? check(known.checks, "shortcuts") : undefined;
    return setting(
      label,
      found && !found.ok ? capital(found.detail) : sub,
      picker(
        label,
        [...listed.map((value) => ({ value, shown: keyLabel(value) })), { value: OTHER_KEYS, shown: "Other…" }],
        now,
        (picked) => void (picked === OTHER_KEYS ? this.capture(key) : this.set(key, picked)),
      ),
    );
  }

  private microphoneRow(known: PageData, label: string, sub: string | null): HTMLElement {
    const value = micValue(known.settings.get("microphone"), known.mics);
    const away = micAway(known.mics, value);
    const used = micInUse(known.mics);
    return setting(
      label,
      away && used ? `Until it is connected, dictation and meetings hear ${used}.` : sub,
      picker(label, micChoices(known.mics, value, SYSTEM_MICROPHONE), value, (picked) => void this.set("microphone", picked)),
    );
  }
}

/** Where API keys are kept: the Mac's Keychain, or Windows' Credential Manager. */
const KEY_STORE = WINDOWS ? "Credential Manager" : "Keychain";

/** The settings shown as segments side by side rather than a list. */
const SEGMENTED = new Set(["appearance", "cleanup_engine", "hindi_script", "meeting_summary", "meeting_words_model"]);

/** The summary's writers in the order the segments show them. */
const SUMMARY_ORDER = ["off", "gemma-4-e4b", "cloud", "claude-plan"];

const THEME_ORDER = ["system", "light", "dark"];

/** The settings that pick a speech model, whose menus name each by its name. */
const SPEECH_MODELS = new Set(["model", "meeting_model"]);
/** The speech model that hears Hindi and English, offered when Auto meets an English-only one. */
const BOTH_LANGUAGES = "nemotron-3.5-1120ms";
/** The Claude models offered for the Claude plan, the default (`CLAUDE_PLAN_MODEL`) first. */
const CLAUDE_MODELS: [string, string][] = [
  ["claude-sonnet-5-5", "Sonnet 5.5"],
  ["claude-opus-5-5", "Opus 5.5"],
  ["claude-haiku-5-5", "Haiku 5.5"],
  ["claude-fable-5-2", "Fable 5.2"],
];

/** How many of Claude Code and Claude Desktop are on this computer but not connected everywhere,
 * and calendars whose sign-in expired. */
function waiting(known: PageData): number {
  const agents = known.agents.filter((agent) => agent.link === "off" || agent.link === "some folders").length;
  return agents + known.calendars.filter((account) => account.state === "expired").length;
}

/** Whether a field has the keys, so letters and arrows are its, not Writing's. */
function isField(focused: Element | null): boolean {
  return (
    focused instanceof HTMLInputElement ||
    focused instanceof HTMLTextAreaElement ||
    focused instanceof HTMLSelectElement ||
    (focused instanceof HTMLElement && focused.isContentEditable)
  );
}

const SVG = "http://www.w3.org/2000/svg";
/** A cross (icons on a 24-unit grid). */
/** A chevron pointing down: a list's, and the checks' while folded. */
const CHEVRON = "M6 9l6 6 6-6";
const FOLD = "M9 6l6 6-6 6";
/** The models' icon buttons: download, stop (a square), edit, delete, and the list's reload. */
const DOWNLOAD = "M12 4v11M7 10l5 5 5-5M5 20h14";
const STOP = "M7 7h10v10H7z";
const PENCIL = "M4 20h4L19 9l-4-4L4 16zM14 6l4 4";
const TRASH = "M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3";
const RELOAD = "M20 11a8 8 0 1 0-2.3 5.7M20 4v7h-7";

/** A button that is an icon only, named for screen readers by `label`. */
function iconButton(d: string, label: string, onClick: () => void): HTMLButtonElement {
  const button = el("button", { type: "button", class: "icon-button", "aria-label": label }, glyph(d)) as HTMLButtonElement;
  button.addEventListener("click", onClick);
  return button;
}

/** One line icon in the text's colour, `className` for its size. */
function glyph(d: string, className = "icon"): SVGSVGElement {
  const svg = document.createElementNS(SVG, "svg");
  for (const [name, value] of Object.entries({
    class: className,
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    "stroke-width": "1.75",
    "stroke-linecap": "round",
    "stroke-linejoin": "round",
    "aria-hidden": "true",
  })) {
    svg.setAttribute(name, value);
  }
  const path = document.createElementNS(SVG, "path");
  path.setAttribute("d", d);
  svg.append(path);
  return svg;
}

/** A check's name as the window says it: the settings, not the file that keeps them. */
function checkName(name: string): string {
  return name === "settings.toml" ? "settings" : name;
}

/** A setting: its name with a small grey tag when it wants one ("Needs a look"), a line under it
 * when there is something to say, and its control. */
function setting(label: string, note: string | null, control: HTMLElement, tag?: string): HTMLElement {
  return el(
    "div",
    { class: "row" },
    el(
      "div",
      { class: "what" },
      el("div", { class: "title" }, label, tag ? el("span", { class: "tag" }, tag) : null),
      note ? el("div", { class: "detail" }, note) : null,
    ),
    el("div", { class: "act" }, control),
  );
}


/** How many days each keeping period keeps; forever and never keep everything. */
const KEPT_DAYS: Record<string, number> = { seven_days: 7, thirty_days: 30, ninety_days: 90 };

/** The question to ask before `key` goes from `now` to the shorter `next`, which deletes at once;
 * null when nothing is deleted by it. */
export function shortening(key: string, now: string, next: string): { title: string; what: string; goLabel: string } | null {
  const days = (value: string) => KEPT_DAYS[value] ?? Infinity;
  if (days(next) >= days(now)) return null;
  const period = `${days(next)} days`;
  const end = "This can't be undone.";
  if (key === "history_retention")
    return { title: `Delete dictations older than ${period}?`, what: `They are deleted now, with their audio. ${end}`, goLabel: "Delete" };
  if (key === "delete_dictation_audio_after")
    return { title: `Delete dictation audio older than ${period}?`, what: `The audio goes now; the words stay. ${end}`, goLabel: "Delete" };
  if (key === "delete_meeting_audio_after")
    return { title: `Delete meeting audio older than ${period}?`, what: `The recordings go now; the transcript, summary, tasks and notes stay. ${end}`, goLabel: "Delete" };
  return null;
}

/** A switch, read out as one. */
function toggle(label: string, on: boolean, flip: (on: boolean) => void): HTMLElement {
  const input = el("input", { type: "checkbox", role: "switch", "aria-label": label, checked: on });
  input.addEventListener("change", () => flip(input.checked));
  return el("label", { class: "switch" }, input, el("span", { "aria-hidden": "true" }));
}

/** A list to pick one of `choices` from, `value` picked, drawn as an outlined button with a
 * chevron; `pick` is told the new one. */
function picker(label: string, choices: Choice[], value: string, pick: (value: string) => void): HTMLElement {
  const select = el(
    "select",
    { "aria-label": label },
    ...choices.map((choice) => el("option", { value: choice.value, selected: choice.value === value }, choice.shown)),
  );
  select.addEventListener("change", () => pick(select.value));
  return el("span", { class: "picker" }, select, glyph(CHEVRON, "icon small"));
}

/** A sentence from the doctor's words, which start in lower case for the terminal. */
function capital(words: string): string {
  return words.charAt(0).toUpperCase() + words.slice(1);
}
