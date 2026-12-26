/** Controls every page uses. */
import { el } from "./el";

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
