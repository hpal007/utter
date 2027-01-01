/** The keys sheet F1 opens: every page's keys, then the page shown's. */
import { el, fill } from "./el";
import { focusBack } from "./focus";
import { isLeaving, leave, stay } from "./motion";
import type { Key, Page } from "./page";

/** The Mac's or the PC's name for the key held with a digit to open a page. */
const MOD = navigator.userAgent.includes("Mac") ? "⌘" : "ctrl";

/** The keys every page has. */
export function everyPage(count: number): Key[] {
  return [
    [`1 – ${count}`, "a page by its number, while no field is typed in"],
    [`${MOD} 1 – ${MOD} ${count}`, "a page by its number, anywhere"],
    ["ctrl+tab, ctrl+shift+tab", "the next page, the one before"],
    [`${MOD} k`, "search everything, or run an action"],
    ["f1", "these keys; esc closes them"],
  ];
}

/** Whether a field has the keys, so letters and digits are its. */
export function typing(): boolean {
  const focused = document.activeElement;
  return (
    focused instanceof HTMLInputElement ||
    focused instanceof HTMLTextAreaElement ||
    focused instanceof HTMLSelectElement ||
    (focused instanceof HTMLElement && focused.isContentEditable)
  );
}

/** The sheet over the page, open or not. */
export class KeysSheet {
  readonly root = el("div", { class: "sheet-back", hidden: true });
  private readonly sheet = el("div", {
    class: "sheet",
    role: "dialog",
    "aria-modal": "true",
    "aria-label": "Keys",
    tabindex: "-1",
  });

  /** Gives the keys back to what had them before it opened. */
  private back: () => void = () => {};

  constructor() {
    this.root.append(this.sheet);
    // Nothing in the sheet takes the keys, so Tab stays on it, not on the page behind.
    this.sheet.addEventListener("keydown", (event) => {
      if (event.key === "Tab") event.preventDefault();
    });
    this.root.addEventListener("click", (event) => {
      if (event.target === this.root) this.close();
    });
  }

  get open(): boolean {
    return !this.root.hidden && !isLeaving(this.root);
  }

  /** Opens on the keys `every` page has (none in the debug window, a page alone), then `shown`'s:
   * the page shown, or Settings over it. */
  show(shown: Pick<Page, "title" | "keys">, every: Key[] = []) {
    fill(
      this.sheet,
      el("header", { class: "sheet-head" }, el("strong", {}, "Keys"), el("span", { class: "dim" }, "esc closes")),
      every.length > 0 ? list("Every page", every) : null,
      shown.keys.length > 0 ? list(shown.title, shown.keys) : null,
    );
    this.back = focusBack();
    stay(this.root);
    this.root.hidden = false;
    this.sheet.focus();
  }

  close() {
    leave(this.root, () => (this.root.hidden = true));
    this.back();
  }
}

function list(title: string, keys: Key[]): HTMLElement {
  return el(
    "section",
    {},
    el("h2", {}, title),
    el(
      "dl",
      { class: "keys" },
      ...keys.flatMap(([key, what]) => [el("dt", {}, ...chips(key)), el("dd", {}, what)]),
    ),
  );
}

/** "page up, page down" as two keys; "1 – 4" as one. */
function chips(key: string): HTMLElement[] {
  return key.split(", ").map((one) => el("kbd", {}, one));
}
