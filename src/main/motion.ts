/**
 * How the window's parts come and go. The movements, their times and what Reduce Motion makes of
 * them are motion.css's; this says when each one starts, and takes off what has left.
 */

/** Where a page comes from: up in another's place, from the right when a call opens, from the
 * left on the way back. */
export type Way = "up" | "right" | "left";

/** How long a row takes to close or open: motion.css's `--t-move`. */
export const MOVE_MS = 200;

/** Brings `page`, already in the document, in from `way`. The classes come off at the end, so
 * that putting it back in the document later does not play it again. */
export function arrive(page: HTMLElement, way: Way) {
  page.classList.remove("arrive", "up", "right", "left");
  // Laid out without them, so that one still coming in starts anew.
  void page.offsetWidth;
  page.classList.add("arrive", way);
  const over = (event: AnimationEvent) => {
    if (event.target !== page) return;
    page.classList.remove("arrive", way);
    page.removeEventListener("animationend", over);
  };
  page.addEventListener("animationend", over);
}

/** Whether `part` is on its way out: it takes no clicks or keys any more. */
export function isLeaving(part: HTMLElement): boolean {
  return part.classList.contains("leaving");
}

/** Lets `part` leave, then runs `gone` to take it away: at once when nothing moves. */
export function leave(part: HTMLElement, gone: () => void) {
  if (isLeaving(part)) return;
  part.classList.add("leaving");
  part.inert = true;
  const moving = part.getAnimations().map((animation) => animation.finished);
  if (moving.length === 0) {
    stay(part);
    gone();
    return;
  }
  void Promise.allSettled(moving).then(() => {
    // Shown again meanwhile.
    if (!isLeaving(part)) return;
    stay(part);
    gone();
  });
}

/** Shows `part`, even one on its way out. */
export function stay(part: HTMLElement) {
  part.classList.remove("leaving");
  part.inert = false;
}

/** Says when `part`, drawn anew with its page, was first shown (`performance.now()`). */
export function shownAt<T extends HTMLElement>(part: T, at: number): T {
  part.style.setProperty("--shown-for", String(Math.round(performance.now() - at)));
  return part;
}
