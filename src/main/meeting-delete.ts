/**
 * Deleting a meeting: Delete meeting on a row's right-click menu, or in the write-up's ⋯ menu,
 * asks first in a small dialog, then sends `meeting.delete`: the app holds the meeting a few
 * seconds for Undo, whether or not the window stays open, and moves its record, write-up and
 * recording to the Trash. Refused while it records or is written up, which the dialog says. Shown
 * over the page, on `document.body`, so a redraw of the page does not take it away.
 */
import { ask, type Answer } from "./ask";
import { TRASH_NAME } from "./choices";
import { el, icon } from "./el";
import { focusBack } from "./focus";
import { orUntitled } from "./meetings";
import "./meeting-delete.css";

/** A trash can. */
export const TRASH = "M4 7h16M10 11v6M14 11v6M6 7l1 12a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-12M9 7V4h6v3";

/** The meeting to delete, and why it cannot be now (recording, being written up), if so. */
export interface ToDelete {
  id: string;
  title: string;
  busy: string | null;
}

/** What is open now, closed by the next one or by `closeAll`. */
let open: { element: HTMLElement; close: () => void } | null = null;

/** Whether the menu or the dialog is open: the page leaves the keys to it meanwhile. */
export function deleting(): boolean {
  return open !== null;
}

function closeAll() {
  open?.close();
}

/** Delete meeting in a small menu: at the pointer for a row's right click, or under `anchor`'s
 * right end for the write-up's ⋯ button. */
export function deleteMenu(event: MouseEvent, meeting: ToDelete, confirmed: () => void, anchor?: HTMLElement) {
  event.preventDefault();
  closeAll();
  const item = el(
    "button",
    { type: "button", class: "menu-row", role: "menuitem", disabled: meeting.busy !== null },
    icon([TRASH]),
    el("span", { class: "grow" }, "Delete meeting"),
    meeting.busy ? el("span", { class: "menu-aside" }, meeting.busy) : null,
  );
  const menu = el("div", { class: "row-menu", role: "menu", "aria-label": orUntitled(meeting.title) }, item);
  const away = (seen: Event) => {
    if (!menu.contains(seen.target as Node)) close();
  };
  const back = focusBack();
  const keys = (pressed: KeyboardEvent) => {
    pressed.stopPropagation();
    if (pressed.key === "Escape") {
      close();
      back();
    }
  };
  const close = () => {
    menu.remove();
    document.removeEventListener("mousedown", away, true);
    document.removeEventListener("contextmenu", away, true);
    window.removeEventListener("blur", close);
    window.removeEventListener("resize", close);
    document.removeEventListener("scroll", close, true);
    if (open?.element === menu) open = null;
  };
  item.addEventListener("click", () => {
    close();
    // The dialog gives the keys back to the row or button the menu came from.
    back();
    confirmDelete(meeting, confirmed);
  });
  menu.addEventListener("keydown", keys);
  document.body.append(menu);
  // At the pointer, or under the button's right end, kept inside the window.
  const { width, height } = menu.getBoundingClientRect();
  const under = anchor?.getBoundingClientRect();
  const x = under ? under.right - width : event.clientX;
  const y = under ? under.bottom + 4 : event.clientY;
  menu.style.left = `${Math.max(8, Math.min(x, window.innerWidth - width - 8))}px`;
  menu.style.top = `${Math.min(y, window.innerHeight - height - 8)}px`;
  document.addEventListener("mousedown", away, true);
  document.addEventListener("contextmenu", away, true);
  window.addEventListener("blur", close);
  window.addEventListener("resize", close);
  document.addEventListener("scroll", close, true);
  open = { element: menu, close };
  item.focus();
}

/** Asks before deleting: the meeting's name, where it goes, Cancel and Delete. `confirmed` is
 * told once the app has taken the delete, from when it can be undone. */
export function confirmDelete(meeting: ToDelete, confirmed: () => void) {
  confirmDialog(
    {
      title: `Delete “${orUntitled(meeting.title)}”?`,
      what: `Its recording, transcript and write-up go to the ${TRASH_NAME}. The day’s note stays.`,
      run: async () => {
        const answer = await ask<null>({ cmd: "meeting.delete", args: { id: meeting.id } });
        return answer.ok ? { ok: true, data: "" } : answer;
      },
    },
    confirmed,
  );
}

/** A delete to ask about: the question, the line under it, and the request that deletes,
 * answered with the line to say once it is done. `goLabel` names the strong button (Delete when
 * not given); `keep` adds a second way out beside it, such as Remove from Utter. */
export interface DeleteAsk {
  title: string;
  what: string;
  run: () => Promise<Answer<string>>;
  goLabel?: string;
  keep?: { label: string; run: () => Promise<Answer<string>> };
}

/** The small dialog that asks before deleting: Cancel, any second way out, and Delete. A refusal
 * shows in it; `deleted` is told the line to say once it is done. The meetings and Settings'
 * models use it. */
export function confirmDialog(asked: DeleteAsk, deleted: (said: string) => void) {
  closeAll();
  const problem = el("p", { class: "delete-problem", role: "alert" });
  const cancel = el("button", { type: "button", class: "delete-cancel" }, "Cancel");
  const keep = asked.keep ? el("button", { type: "button", class: "delete-cancel" }, asked.keep.label) : null;
  const go = el("button", { type: "button", class: "delete-go" }, asked.goLabel ?? "Delete");
  const buttons = [cancel, keep, go].filter((button): button is HTMLButtonElement => button !== null);
  const dialog = el(
    "div",
    { class: asked.keep ? "delete-dialog wide" : "delete-dialog", role: "alertdialog", "aria-modal": "true", "aria-labelledby": "delete-title", "aria-describedby": "delete-what" },
    el("h2", { id: "delete-title" }, asked.title),
    el("p", { id: "delete-what" }, asked.what),
    problem,
    el("div", { class: "delete-buttons" }, ...buttons),
  );
  const back = el("div", { class: "delete-back" }, dialog);
  const giveBack = focusBack();
  const close = () => {
    back.remove();
    if (open?.element === back) open = null;
    giveBack();
  };
  cancel.addEventListener("click", close);
  back.addEventListener("mousedown", (event) => {
    if (event.target === back) close();
  });
  back.addEventListener("keydown", (event) => {
    event.stopPropagation();
    if (event.key === "Escape") {
      event.preventDefault();
      close();
    } else if (event.key === "Tab") {
      // The keyboard stays on the dialog's buttons.
      event.preventDefault();
      const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
      buttons[(at + (event.shiftKey ? buttons.length - 1 : 1)) % buttons.length].focus();
    }
  });
  const runs = async (run: () => Promise<Answer<string>>) => {
    for (const button of buttons) button.disabled = true;
    const answer = await run();
    if (answer.ok) {
      close();
      deleted(answer.data);
      return;
    }
    problem.textContent = answer.error;
    for (const button of buttons) button.disabled = false;
  };
  go.addEventListener("click", () => void runs(asked.run));
  if (keep && asked.keep) {
    const kept = asked.keep.run;
    keep.addEventListener("click", () => void runs(kept));
  }
  document.body.append(back);
  open = { element: back, close };
  cancel.focus();
}
