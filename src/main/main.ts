/**
 * The window's entry: a top bar over the page (the Dictation and Meetings tabs, the path after
 * them, Search and the gear), the Settings page under the bar with Writing in it, ⌘K, the keys sheet, and
 * the keys every page has. It follows the appearance chosen in settings.toml, and asks again
 * whenever the window is focused.
 */
import "../overlay/tokens.css";
import "./Main.css";
import { listen } from "@tauri-apps/api/event";
import { followTheme } from "../overlay/look";
import { CommandK } from "./cmdk";
import { el, fill, icon } from "./el";
import { followTips, tip } from "./tip";
import { HistoryPage } from "./history";
import { everyPage, KeysSheet, typing } from "./keys";
import { MeetingPage } from "./meeting";
import type { Page } from "./page";
import { SETTINGS_KEYS, Settings, settingsIndex, type SectionId } from "./settings";
import { takeDictation } from "./typed";
import { WordsPage } from "./words";

const root = document.getElementById("root");
if (!root) throw new Error("main.html has no #root");
// The Mac's window buttons sit at the top bar's left end (`Main.css`).
if (navigator.userAgent.includes("Mac")) document.documentElement.dataset.os = "macos";

const meeting = new MeetingPage();
const history = new HistoryPage();
const words = new WordsPage();
const pages: Page[] = [history, meeting];
/** Settings to the keys sheet, which lists its keys while it is shown. */
const SETTINGS_PAGE = { title: "Settings", keys: SETTINGS_KEYS };

/** Settings, a page over whichever page is shown, which Back returns to as it was. */
const settings = new Settings({
  changed: (open) => {
    lightTabs();
    settingsButton.classList.toggle("on", open);
    settingsButton.setAttribute("aria-pressed", open ? "true" : "false");
    // Settings has no path: the lit gear says it is open.
    fill(pageName, open ? null : (pages[current].crumb ?? null));
  },
  writing: words,
});

/** Each page's name on its tab, which says Meetings for the Meeting page. */
const TABS: Record<string, string> = { meeting: "Meetings", dictation: "Dictation" };

/** The page named `meetings` is the Meeting page, on its list. */
const PAGE_ALIASES: Record<string, string> = { meetings: "meeting" };

/** The names the Writing page goes by (`utter --page words`), which open Settings on it. */
function writingAsked(page: string): boolean {
  return page === "words" || page === "writing";
}

/** The page named `wanted`, or -1. */
function pageNamed(wanted: string): number {
  const name = PAGE_ALIASES[wanted] ?? wanted;
  return pages.findIndex((page) => page.title.toLowerCase() === name);
}

/** Where the window keeps the page last shown, for `#last` (Open Utter, the Dock). */
const LAST_PAGE = "utter.lastPage";

/** The page last shown, or Dictation when none was; browser storage can be refused. */
function lastPage(): string {
  try {
    return localStorage.getItem(LAST_PAGE) ?? "dictation";
  } catch {
    return "dictation";
  }
}

/** The meeting whose write-up `page` names (`meeting:<id>`, the note pop-up's Open ↗), if it
 * names one. */
function meetingAsked(page: string): string | null {
  return page.startsWith("meeting:") ? page.slice("meeting:".length) || null : null;
}

/** Settings' section and row a page names (`setup:dictation:Microphone`, an overlay notice's
 * click), or null for any other page. */
function settingsAsked(page: string): { section: SectionId; row: string | null } | null {
  if (!page.startsWith("setup:")) return null;
  const [section, ...row] = page.slice("setup:".length).split(":");
  return { section: section as SectionId, row: row.join(":") || null };
}

/** The page the window opens on: the one named after `#` (`last`, the one left), else the one
 * left, with Settings over it for `#setup`, and Meetings on its write-up for `#meeting:<id>`. */
const asked = location.hash.slice(1);
const askedMeeting = meetingAsked(asked);
const wanted = asked === "last" || asked === "setup" || settingsAsked(asked) || writingAsked(asked) ? lastPage() : askedMeeting ? "meeting" : asked;
let current = Math.max(pageNamed(wanted), 0);
if (wanted === "meetings") meeting.showList();

const sheet = new KeysSheet();

/** ⌘K over the window, which lands on what is picked through the pages. */
const commandK = new CommandK({
  openMeeting: (id) => {
    show(pageNamed("meeting"));
    void meeting.open(id);
  },
  showDictation: (query, id) => {
    show(pageNamed("dictation"));
    void history.showFound(query, id);
  },
  showWord: (word) => {
    settings.show("writing");
    void words.showWord(word);
  },
  openSettings: (section, row) => settings.show(section as SectionId, row),
  recording: () => meeting.badge() !== null,
  startMeeting: () => {
    meeting.showList();
    show(pageNamed("meeting"));
    void meeting.record();
  },
  stopMeeting: () => void meeting.stop(),
  settings: settingsIndex,
});
const body = el("main", { class: "body" });

/** The gear's icon, and Search's (icons on a 24-unit grid). */
const GEAR = [
  "M12 9a3 3 0 1 0 0 6a3 3 0 1 0 0-6z",
  "M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z",
];
const SEARCH = ["M11 4a7 7 0 1 0 0 14a7 7 0 1 0 0-14zM20 20l-4-4"];

/** The tabs: Dictation then Meetings (⌘1, ⌘2), the one shown raised, the meeting's clock on Meetings while
 * one records. */
const tabs = pages.map((page, index) => {
  const tab = el(
    "button",
    // The tab's key on hover: ⌘1 for Dictation, ⌘2 for Meetings (Ctrl on Windows).
    { type: "button", class: "top-tab", role: "tab", ...tip(TABS[page.title.toLowerCase()] ?? page.title, `${navigator.userAgent.includes("Mac") ? "⌘" : "Ctrl+"}${index + 1}`) },
    TABS[page.title.toLowerCase()] ?? page.title,
    el("span", { class: "top-tab-badge" }),
  );
  tab.addEventListener("click", () => {
    // Meetings, clicked on a write-up or the call recording, goes back to the list; under Settings, any tab
    // goes back to its page as it was left.
    if (!settings.open && page === meeting && index === current && meeting.backHome()) return;
    show(index);
  });
  return tab;
});

/** Each tab's mark beside its name: the meeting's clock while it records. */
function drawBadges() {
  pages.forEach((page, index) => {
    const badge = tabs[index]?.querySelector(".top-tab-badge");
    if (badge) badge.textContent = page.badge?.() ?? "";
  });
}
window.setInterval(drawBadges, 500);

/** The gear opens Settings, and closes it again while it is open. */
const settingsButton = iconButton("Settings", GEAR, () => (settings.open ? settings.close() : settings.show()));
/** Search at the top bar's right end, which opens ⌘K. */
const searchButton = el(
  "button",
  { type: "button", class: "top-search", "aria-label": "Search", ...tip("Search everything", navigator.userAgent.includes("Mac") ? "⌘K" : "Ctrl+K") },
  icon(SEARCH),
  el("span", { class: "grow" }, "Search"),
  el("kbd", {}, navigator.userAgent.includes("Mac") ? "⌘K" : "Ctrl K"),
);
searchButton.addEventListener("click", () => commandK.show());
/** The path after the tabs: a write-up's "/ its folder"; nothing while Settings is open. */
const pageName = el("span", { class: "page-name", "data-tauri-drag-region": true });

// The top bar, after the window buttons: the tabs and the path above the page, then Search and
// the gear at its right end. The bar moves the window.
fill(
  root,
  el(
    "div",
    { class: "frame" },
    el(
      "div",
      { class: "frame-main" },
      el(
        "header",
        { class: "top", "data-tauri-drag-region": true },
        el("div", { class: "top-tabs", role: "tablist", "aria-label": "Pages" }, ...tabs),
        pageName,
        el("span", { class: "grow", "data-tauri-drag-region": true }),
        searchButton,
        settingsButton,
      ),
      body,
    ),
  ),
  settings.root,
  commandK.root,
  sheet.root,
);

/** A plain icon button for the chrome, labelled for screen readers. */
function iconButton(label: string, paths: string[], act: () => void): HTMLButtonElement {
  const made = el("button", { type: "button", class: "chrome-button", "aria-label": label, ...tip(label) }, icon(paths));
  made.addEventListener("click", act);
  return made;
}


/** Shows the page at `index`. */
function show(index: number) {
  if (index < 0 || index >= pages.length) return;
  // A page asked for (a digit, the menu bar, `utter --page`) is shown in Settings' place.
  if (settings.open) settings.close();
  if (index !== current) pages[current].hidden();
  current = index;
  lightTabs();
  // The top bar shows the path above the page (a meeting's "Meetings"), never the page's own
  // name: its header says that.
  fill(pageName, pages[index].crumb);
  fill(body, pages[index].root);
  pages[index].shown();
  try {
    localStorage.setItem(LAST_PAGE, pages[index].title.toLowerCase());
  } catch {
    // Not remembered: the window opens on Dictation next time.
  }
}

/** Raises the tab of the page shown, none while Settings is (the gear is lit instead). */
function lightTabs() {
  tabs.forEach((tab, i) => {
    const on = i === current && !settings.open;
    tab.classList.toggle("on", on);
    tab.setAttribute("aria-selected", on ? "true" : "false");
  });
}

document.addEventListener("keydown", (event) => {
  // ⌘K (Ctrl+K on Windows) opens or closes the search over everything, on any page.
  if ((event.metaKey || event.ctrlKey) && !event.altKey && !event.shiftKey && event.key.toLowerCase() === "k") {
    event.preventDefault();
    if (commandK.open) commandK.close();
    else if (!sheet.open) commandK.show();
    return;
  }
  // ⌘K keeps the keys while open.
  if (commandK.open) return;
  // ⌘, (Ctrl+, on Windows) opens Settings, as in every Mac app.
  if ((event.metaKey || event.ctrlKey) && event.key === ",") {
    event.preventDefault();
    settings.show();
    return;
  }
  if (sheet.open) {
    if (event.key === "Escape" || event.key === "F1") {
      event.preventDefault();
      sheet.close();
    }
    return;
  }
  if (event.key === "F1") {
    event.preventDefault();
    sheet.show(settings.onWriting ? words : settings.open ? SETTINGS_PAGE : pages[current], everyPage(pages.length));
    return;
  }
  // Settings keeps the keys, its fields' and Escape for Back, but for ⌘ or Ctrl with a digit and
  // Ctrl+Tab, which open a page in its place below.
  const leaving = (event.ctrlKey && event.key === "Tab") || ((event.metaKey || event.ctrlKey) && !event.altKey && /^[1-9]$/.test(event.key));
  if (settings.open && !leaving) {
    settings.key(event);
    return;
  }
  // ⌘[ from a write-up or a live call to Meetings home, even in a field; ⌘← too, while no field has the keys
  // (in one it moves the cursor to the line's start).
  // Ctrl in ⌘'s place on Windows.
  const [mod, other] = navigator.userAgent.includes("Mac") ? [event.metaKey, event.ctrlKey] : [event.ctrlKey, event.metaKey];
  const back = mod && !other && !event.altKey && !event.shiftKey && (event.key === "[" || (event.key === "ArrowLeft" && !typing()));
  if (back && pages[current] === meeting && meeting.backHome()) {
    event.preventDefault();
    return;
  }
  if (event.ctrlKey && event.key === "Tab") {
    event.preventDefault();
    show((current + (event.shiftKey ? pages.length - 1 : 1)) % pages.length);
    return;
  }
  const digit = /^[1-9]$/.test(event.key) ? Number(event.key) - 1 : -1;
  if (digit >= 0 && (event.metaKey || event.ctrlKey) && !event.altKey) {
    event.preventDefault();
    show(digit);
    return;
  }
  if (typing()) return;
  if (digit >= 0 && !event.metaKey && !event.ctrlKey && !event.altKey) {
    event.preventDefault();
    show(digit);
    return;
  }
  // A button or tab with the focus keeps Space and Enter.
  const focused = document.activeElement;
  if ((event.key === " " || event.key === "Enter") && focused instanceof HTMLButtonElement) return;
  if (pages[current].key(event)) event.preventDefault();
});

show(current);
if (askedMeeting) void meeting.open(askedMeeting);
// Dictation into this window lands at the cursor of its focused field.
takeDictation();
// The theme in settings.toml, and each change to it from Settings or a terminal, at once.
followTheme();
// The app asks to show a page (the menu bar, `utter --page`) in a window already open.
void listen<string>("show-page", (event) => {
  if (event.payload === "setup") {
    settings.show();
    return;
  }
  const at = settingsAsked(event.payload);
  if (at) {
    settings.show(at.section, at.row);
    return;
  }
  if (writingAsked(event.payload)) {
    settings.show("writing");
    return;
  }
  const id = meetingAsked(event.payload);
  const index = pageNamed(id ? "meeting" : event.payload);
  if (index < 0) return;
  if (event.payload === "meetings") meeting.showList();
  show(index);
  if (id) void meeting.open(id);
});
// Back from System Settings, or after `utter` in a terminal: ask again.
window.addEventListener("focus", () => {
  // `utter folders` or `utter meeting file` may have changed them meanwhile.
  void meeting.readFolders();
  pages[current].focused();
  settings.focused();
});

followTips();
if (asked === "setup") settings.show();
if (writingAsked(asked)) settings.show("writing");
const askedSettings = settingsAsked(asked);
if (askedSettings) settings.show(askedSettings.section, askedSettings.row);
