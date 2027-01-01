/**
 * Meeting folders in the window: the write-up's Folder menu (No folder, the folders, New folder…
 * typed in place, Manage folders…) and the Manage folders dialog (Rename and Delete for each,
 * Delete asking first). Shown on `document.body`, like the delete menu and dialog, so a redraw
 * of the page does not take them away.
 */
import { ask } from "./ask";
import { placeMenu } from "./controls";
import { el, icon } from "./el";
import { focusBack, keepTab } from "./focus";
import { leave } from "./motion";
import type { Folder } from "../bindings";
import "./meeting-delete.css";
import "./meeting-folders.css";

const FOLDER = "M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z";
const NONE = "M5 12h14";
const PLUS = "M12 5v14M5 12h14";
const PENCIL = "M12 20h9M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4z";
const TICK = "M5 12l5 5 9-10";

/** What is open now, closed by the next one. */
let open: { element: HTMLElement; close: () => void } | null = null;

/** Whether the menu or the dialog is open: the page leaves the keys to it meanwhile. */
export function filing(): boolean {
  return open !== null;
}

/** Files the meeting `id`: into the folder named `folder` (made when new), out of its folder
 * for `""`, left where it is for `null`; `series` sends its later meetings along, or none. */
export async function fileMeeting(id: string, folder: string | null, series: boolean | null = null) {
  return ask<string>({ cmd: "meeting.file", args: { id, folder, series } });
}

/** Shows `menu` under `anchor`, kept inside the window, closed by a click elsewhere, Escape, the
 * window losing the keys, a resize or a scroll; gives back what closes it. */
function showMenu(menu: HTMLElement, anchor: HTMLElement): () => void {
  open?.close();
  const away = (seen: Event) => {
    if (!menu.contains(seen.target as Node)) close();
  };
  const close = () => {
    leave(menu, () => menu.remove());
    document.removeEventListener("mousedown", away, true);
    window.removeEventListener("blur", close);
    window.removeEventListener("resize", close);
    document.removeEventListener("scroll", close, true);
    if (open?.element === menu) open = null;
  };
  const giveBack = focusBack();
  menu.addEventListener("keydown", (event) => {
    event.stopPropagation();
    if (event.key === "Escape") {
      close();
      giveBack();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const rows = [...menu.querySelectorAll<HTMLButtonElement>(".menu-row:not(:disabled):not([hidden])")];
      const at = rows.indexOf(document.activeElement as HTMLButtonElement);
      const next = event.key === "ArrowDown" ? (at + 1) % rows.length : (at <= 0 ? rows.length : at) - 1;
      rows[next]?.focus();
    }
  });
  document.body.append(menu);
  const place = anchor.getBoundingClientRect();
  placeMenu(menu, place.left, place.bottom + 4);
  document.addEventListener("mousedown", away, true);
  window.addEventListener("blur", close);
  window.addEventListener("resize", close);
  document.addEventListener("scroll", close, true);
  open = { element: menu, close };
  menu.querySelector<HTMLButtonElement>("[aria-checked='true']")?.focus();
  return close;
}

/** The Folder row's menu under `anchor`: No folder, the folders A to Z with the one it is in
 * ticked, New folder… (a name typed in place) and Manage folders…. */
export function folderMenu(
  anchor: HTMLElement,
  folders: Folder[],
  current: string | null,
  choose: (folder: { name: string } | null) => void,
  manage: () => void,
) {
  const row = (path: string, label: string, ticked: boolean, act: () => void) => {
    const made = el(
      "button",
      { type: "button", class: "menu-row", role: "menuitemradio", "aria-checked": ticked ? "true" : "false" },
      icon([path]),
      el("span", { class: "grow" }, label),
      ticked ? el("span", { class: "menu-tick" }, icon([TICK])) : null,
    );
    made.addEventListener("click", act);
    return made;
  };
  const name = el("input", { type: "text", class: "folder-name-field", placeholder: "Folder name", "aria-label": "New folder's name", maxlength: "40" });
  const add = el("button", { type: "button", class: "btn small" }, "Add");
  const adding = el("div", { class: "folder-new", hidden: true }, icon([FOLDER]), name, add);
  const addIt = () => {
    if (!name.value.trim()) return name.focus();
    close();
    choose({ name: name.value.trim() });
  };
  add.addEventListener("click", addIt);
  const newRow = el("button", { type: "button", class: "menu-row", role: "menuitem" }, icon([PLUS]), el("span", { class: "grow" }, "New folder…"));
  newRow.addEventListener("click", () => {
    newRow.hidden = true;
    adding.hidden = false;
    name.focus();
  });
  name.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && name.value.trim()) {
      event.preventDefault();
      addIt();
    }
  });
  const manageRow = el("button", { type: "button", class: "menu-row", role: "menuitem" }, icon([PENCIL]), el("span", { class: "grow" }, "Manage folders…"));
  manageRow.addEventListener("click", () => {
    close();
    manage();
  });
  manageRow.disabled = folders.length === 0;
  const menu = el(
    "div",
    { class: "row-menu folder-menu", role: "menu", "aria-label": "Folder" },
    row(NONE, "No folder", current === null, () => {
      close();
      choose(null);
    }),
    ...folders.map((folder) =>
      row(FOLDER, folder.name, folder.id === current, () => {
        close();
        choose({ name: folder.name });
      }),
    ),
    el("div", { class: "menu-line", role: "separator" }),
    newRow,
    adding,
    manageRow,
  );
  const close = showMenu(menu, anchor);
}

/** Manage folders: each folder with Rename (typed in place) and Delete, which asks first and
 * says how many meetings it leaves with no folder. `changed` is told after each change, with
 * the line to say. */
export function manageFolders(folders: Folder[], changed: (said: string) => Promise<Folder[]>) {
  open?.close();
  const list = el("div", { class: "folders-list" });
  const problem = el("p", { class: "delete-problem", role: "alert" });
  const done = el("button", { type: "button", class: "btn" }, "Done");
  const dialog = el(
    "div",
    { class: "delete-dialog folders-dialog", role: "dialog", "aria-modal": "true", "aria-labelledby": "folders-title" },
    el("h2", { id: "folders-title" }, "Folders"),
    list,
    problem,
    el("div", { class: "delete-buttons" }, done),
  );
  const back = el("div", { class: "delete-back" }, dialog);
  const giveBack = focusBack();
  const close = () => {
    leave(back, () => back.remove());
    if (open?.element === back) open = null;
    giveBack();
  };
  /** After a change: the folders as they are now, or the dialog closed when none are left. */
  const after = async (said: string) => {
    problem.textContent = "";
    const now = await changed(said);
    if (now.length === 0) close();
    else draw(now);
  };
  /** Saves the name being typed, if one is; whether there is nothing left unsaved. */
  let saveName: (() => Promise<boolean>) | null = null;
  const draw = (shown: Folder[]) => {
    saveName = null;
    list.replaceChildren(
      ...shown.map((folder) => {
        const rename = el("button", { type: "button", class: "btn small plain" }, "Rename");
        const remove = el("button", { type: "button", class: "btn small plain" }, "Delete");
        const line = el("div", { class: "folder-line" }, icon([FOLDER]), el("span", { class: "folder-line-name" }, folder.name), el("span", { class: "folder-line-count" }, String(folder.meetings)), rename, remove);
        rename.addEventListener("click", () => {
          const field = el("input", { type: "text", class: "folder-name-field", value: folder.name, "aria-label": `New name for ${folder.name}`, maxlength: "40" });
          line.replaceChildren(icon([FOLDER]), field);
          field.focus();
          field.select();
          const save = async () => {
            // One rename at a time: a second Enter meanwhile would find no folder by the old name.
            if (field.readOnly) return false;
            if (field.value.trim() === folder.name) {
              draw(shown);
              return true;
            }
            field.readOnly = true;
            const answer = await ask<string>({ cmd: "folders.rename", args: { name: folder.name, new_name: field.value } });
            if (answer.ok) await after(answer.data);
            else {
              problem.textContent = answer.error;
              field.readOnly = false;
            }
            return answer.ok;
          };
          saveName = save;
          field.addEventListener("keydown", (event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              event.stopPropagation();
              draw(shown);
            } else if (event.key === "Enter") {
              event.preventDefault();
              void save();
            }
          });
        });
        remove.addEventListener("click", () => {
          const left = folder.meetings === 1 ? "1 meeting is" : `${folder.meetings} meetings are`;
          const cancel = el("button", { type: "button", class: "btn small" }, "Cancel");
          const go = el("button", { type: "button", class: "btn small main" }, "Delete");
          cancel.addEventListener("click", () => draw(shown));
          go.addEventListener("click", async () => {
            go.disabled = true;
            const answer = await ask<number>({ cmd: "folders.delete", args: { name: folder.name } });
            if (answer.ok) await after(`${folder.name} is deleted; ${answer.data === 1 ? "1 meeting is" : `${answer.data} meetings are`} in no folder now.`);
            else {
              problem.textContent = answer.error;
              go.disabled = false;
            }
          });
          line.replaceChildren(
            el("span", { class: "folder-ask" }, `Delete “${folder.name}”? ${folder.meetings === 0 ? "No meetings are in it." : `${left} left with no folder.`}`),
            cancel,
            go,
          );
          cancel.focus();
        });
        return line;
      }),
    );
  };
  done.addEventListener("click", async () => {
    // A name still being typed is kept; one refused stays open with why.
    if (!saveName || (await saveName())) close();
  });
  back.addEventListener("mousedown", (event) => {
    if (event.target === back) close();
  });
  back.addEventListener("keydown", (event) => {
    event.stopPropagation();
    if (event.key === "Escape") {
      event.preventDefault();
      close();
    } else keepTab(event, dialog);
  });
  draw(folders);
  document.body.append(back);
  open = { element: back, close };
  done.focus();
}
