/** Controls every page uses. */
import { el } from "./el";

/** How long an answer may take before the page says it is waiting. Most come within a few
 * milliseconds, when a waiting line would only blink. */
export const WAIT_MS = 150;

/** Puts `menu`, already in the document, with its left end (or its right, `end`) at the point it
 * came from, kept inside the window, and has it grow out of that point (`.row-menu`). */
export function placeMenu(menu: HTMLElement, x: number, y: number, end: "left" | "right" = "left") {
  // Its laid-out size: getBoundingClientRect would give the size its opening has reached.
  const width = menu.offsetWidth;
  const height = menu.offsetHeight;
  const left = Math.max(8, Math.min(end === "right" ? x - width : x, window.innerWidth - width - 8));
  const top = Math.max(8, Math.min(y, window.innerHeight - height - 8));
  menu.style.left = `${left}px`;
  menu.style.top = `${top}px`;
  menu.style.transformOrigin = `${x - left}px ${y - top}px`;
}

/** A small button; its key works but is not shown: shortcuts show only in menus. */
export function keyed(label: string, key: string, act: () => void, disabled = false): HTMLButtonElement {
  const made = el("button", { type: "button", class: "keyed", "aria-keyshortcuts": key }, label);
  made.disabled = disabled;
  made.addEventListener("click", act);
  return made;
}

/** One of `choices` as a row of segments on a track, `value` raised; `pick` is told the new one. */
export function segmented(
  label: string,
  choices: { value: string; shown: string }[],
  value: string,
  pick: (value: string) => void,
): HTMLElement {
  const made = el(
    "span",
    { class: "seg", role: "radiogroup", "aria-label": label },
    ...choices.map((choice) => {
      const on = choice.value === value;
      const made = el(
        "button",
        { type: "button", class: on ? "on" : undefined, role: "radio", "aria-checked": on ? "true" : "false" },
        choice.shown,
      );
      made.addEventListener("click", () => {
        if (!on) pick(choice.value);
      });
      return made;
    }),
  );
  // The arrow keys move among the segments, as in any radio group; Space or Enter picks one, so
  // passing over a choice never sets it.
  made.addEventListener("keydown", (event) => {
    const by = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1 : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0;
    if (by === 0 || event.metaKey || event.ctrlKey || event.altKey) return;
    const segments = [...made.querySelectorAll("button")];
    const at = segments.indexOf(document.activeElement as HTMLButtonElement);
    if (at < 0) return;
    event.preventDefault();
    event.stopPropagation();
    segments[(at + by + segments.length) % segments.length].focus();
  });
  return made;
}
