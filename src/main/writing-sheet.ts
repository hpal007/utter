/**
 * The Writing page's pop-ups, on `document.body` so a redraw of the page does not take them away:
 * a small sheet to add or edit a word or a snippet, and a dialog that
 * asks before deleting one. Esc or a click on the scrim closes either; the keyboard stays inside.
 */
import { el, icon } from "./el";
import { focusBack, keepTab } from "./focus";
import { leave } from "./motion";
import "./writing.css";

/** One field of the sheet: its label, what it holds now, and whether it takes several lines. */
export interface Field {
  label: string;
  value: string;
  placeholder?: string;
  lines?: boolean;
}

/** What a save or a delete answers: null once done, else why not, shown in the pop-up. */
export type Outcome = Promise<string | null>;

const CROSS = "M6 6l12 12M18 6L6 18";

/** The pop-up open now, if one is. */
let open: (() => void) | null = null;

/** Whether a pop-up is open: the page leaves the keys to it meanwhile. */
export function sheetOpen(): boolean {
  return open !== null;
}

/** The scrim with `dialog` on it, closed by Esc, the scrim, or the returned `close`. While
 * `keeps()` says so, a click on the scrim leaves it open: something typed would be lost. */
function show(dialog: HTMLElement, first: HTMLElement, keeps: () => boolean = () => false): () => void {
  open?.();
  const back = el("div", { class: "writing-back" }, dialog);
  const giveBack = focusBack();
  const close = () => {
    leave(back, () => back.remove());
    if (open === close) open = null;
    giveBack();
  };
  back.addEventListener("mousedown", (event) => {
    if (event.target === back && !keeps()) close();
  });
  back.addEventListener("keydown", (event) => {
    // The page's keys stay off while it is open.
    event.stopPropagation();
    if (event.key === "Escape") {
      event.preventDefault();
      close();
    } else keepTab(event, dialog);
  });
  document.body.append(back);
  open = close;
  first.focus();
  return close;
}

/** The sheet to add or edit: `title`, the `fields`, Cancel and `saveLabel`. `save` gets the
 * fields' values in order; the sheet closes once it answers null. */
export function editSheet(title: string, fields: Field[], saveLabel: string, save: (values: string[]) => Outcome, hint?: string) {
  const inputs = fields.map((field) => {
    const attributes = { "aria-label": field.label, placeholder: field.placeholder, spellcheck: "false" };
    const input = field.lines ? el("textarea", { ...attributes, rows: "5" }) : el("input", { ...attributes, type: "text" });
    input.value = field.value;
    return input;
  });
  const problem = el("p", { class: "writing-problem", role: "alert" });
  const cancel = el("button", { type: "button", class: "btn" }, "Cancel");
  const go = el("button", { type: "submit", class: "btn main" }, saveLabel);
  const shut = el("button", { type: "button", class: "writing-close", "aria-label": "Close" }, icon([CROSS]));
  const form = el(
    "form",
    { class: "writing-sheet", role: "dialog", "aria-modal": "true", "aria-label": title },
    el("header", { class: "writing-sheet-head" }, el("h2", {}, title), shut),
    el(
      "div",
      { class: "writing-sheet-body" },
      ...fields.map((field, index) => el("label", { class: "writing-field" }, el("span", {}, field.label), inputs[index])),
      hint ? el("p", { class: "writing-pick-line" }, hint) : null,
      problem,
    ),
    el("div", { class: "writing-buttons" }, cancel, go),
  );
  // Once a field changed, only Cancel, × or Esc close it.
  const close = show(form, inputs[0], () => inputs.some((input, index) => input.value !== fields[index].value));
  cancel.addEventListener("click", close);
  shut.addEventListener("click", close);
  for (const input of inputs) {
    // ⌘↩ in a field of several lines saves too.
    (input as HTMLElement).addEventListener("keydown", (event) => {
      if (input instanceof HTMLTextAreaElement && event.key === "Enter" && (event.metaKey || event.ctrlKey)) form.requestSubmit();
    });
  }
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    go.disabled = true;
    go.textContent = saveLabel === "Add" ? "Adding…" : "Saving…";
    const why = await save(inputs.map((input) => input.value));
    go.disabled = false;
    go.textContent = saveLabel;
    if (why === null) close();
    else problem.textContent = why;
  });
}

/** Asks before deleting: `title`, what happens, Cancel and Delete, Cancel focused. */
export function confirmSheet(title: string, what: string, remove: () => Outcome) {
  const problem = el("p", { class: "writing-problem", role: "alert" });
  const cancel = el("button", { type: "button", class: "btn" }, "Cancel");
  const go = el("button", { type: "button", class: "btn main" }, "Delete");
  const dialog = el(
    "div",
    { class: "writing-confirm", role: "alertdialog", "aria-modal": "true", "aria-label": title },
    el("h2", {}, title),
    el("p", {}, what),
    problem,
    el("div", { class: "writing-buttons" }, cancel, go),
  );
  const close = show(dialog, cancel);
  cancel.addEventListener("click", close);
  go.addEventListener("click", async () => {
    go.disabled = true;
    cancel.disabled = true;
    go.textContent = "Deleting…";
    const why = await remove();
    go.textContent = "Delete";
    go.disabled = false;
    cancel.disabled = false;
    if (why === null) close();
    else problem.textContent = why;
  });
}

/** Lists `options`, each with a box ticked, under `title` and `what`; Cancel and the add button,
 * which counts the ticked ones. `add` gets the ticked options; the sheet closes once it answers null. */
export function pickSheet(title: string, what: string, options: string[], add: (chosen: string[]) => Outcome) {
  const boxes = options.map((option) => {
    const box = el("input", { type: "checkbox", "aria-label": option });
    box.checked = true;
    return box;
  });
  const problem = el("p", { class: "writing-problem", role: "alert" });
  const cancel = el("button", { type: "button", class: "btn" }, "Cancel");
  const go = el("button", { type: "submit", class: "btn main" });
  const shut = el("button", { type: "button", class: "writing-close", "aria-label": "Close" }, icon([CROSS]));
  const chosen = () => options.filter((_, index) => boxes[index].checked);
  const count = () => {
    const n = chosen().length;
    go.textContent = n === 1 ? "Add 1 word" : `Add ${n} words`;
    go.disabled = n === 0;
  };
  const form = el(
    "form",
    { class: "writing-sheet", role: "dialog", "aria-modal": "true", "aria-label": title },
    el("header", { class: "writing-sheet-head" }, el("h2", {}, title), shut),
    el(
      "div",
      { class: "writing-sheet-body" },
      el("p", { class: "writing-pick-line" }, what),
      el(
        "div",
        { class: "writing-picks" },
        ...options.map((option, index) => el("label", { class: "writing-pick" }, boxes[index], el("span", {}, option))),
      ),
      problem,
    ),
    el("div", { class: "writing-buttons" }, cancel, go),
  );
  count();
  for (const box of boxes) box.addEventListener("change", count);
  const close = show(form, go);
  cancel.addEventListener("click", close);
  shut.addEventListener("click", close);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    go.disabled = true;
    const why = await add(chosen());
    count();
    if (why === null) close();
    else problem.textContent = why;
  });
}
