/**
 * The window's tooltips, in place of the system's `title`: what a control does and its key, under
 * it. A control names its own with `tip` or `setTip`; `followTips`, once for the window, shows
 * them. After a short wait for the first, the next one along shows at once.
 */
import { el } from "./el";
import "./tip.css";

/** The wait on a control with words, which mostly say what it does. */
const WORDS_MS = 600;
/** The wait on one that is only an icon, or that can't be pressed: the tip is the only answer. */
const QUICK_MS = 200;
/** How long after one tip goes the next still shows at once. */
const NEXT_MS = 300;

/** The attributes that give an element its tip: `el("button", { ...tip("Copy", "C") }, …)`. */
export function tip(words: string, key?: string): Record<string, string | undefined> {
  return { "data-tip": words, "data-tip-key": key };
}

/** The attributes of a tip that says more than the element's name does, which a screen reader
 * reads out too. */
export function tipMore(words: string): Record<string, string | undefined> {
  return { ...tip(words), "aria-description": words };
}

/** Gives `element` the tip `words`, or none for `""`. Words that say more than its name does
 * (why it can't be pressed) are read out by a screen reader too. */
export function setTip(element: HTMLElement, words: string, key?: string) {
  const put = (name: string, value: string | undefined) => (value ? element.setAttribute(name, value) : element.removeAttribute(name));
  put("data-tip", words);
  put("data-tip-key", key);
  const name = element.getAttribute("aria-label") ?? element.textContent ?? "";
  put("aria-description", name.includes(words) ? undefined : words);
}

/** How long the pointer rests on a control before its tip shows. */
export function tipWait(control: { words: boolean; disabled: boolean }, sinceLast: number): number {
  if (sinceLast < NEXT_MS) return 0;
  return control.words && !control.disabled ? WORDS_MS : QUICK_MS;
}

/** The element at or over `target` that has a tip to show: one that only repeats the words it
 * shows (a title, a name) has one only while they are cut short. */
function tipped(target: EventTarget | null): HTMLElement | null {
  const found = target instanceof Element ? target.closest<HTMLElement>("[data-tip]") : null;
  if (!found) return null;
  const repeats = !found.dataset.tipKey && found.textContent?.trim() === found.dataset.tip;
  return repeats && found.scrollWidth <= found.clientWidth ? null : found;
}

/** Shows the tips of everything in the document, from now on. */
export function followTips() {
  const box = el("div", { class: "tip", role: "tooltip", hidden: true });
  document.body.append(box);
  /** The control whose tip shows or is waited for. */
  let on: HTMLElement | null = null;
  /** The tip put away by a press, kept away until the pointer leaves its control. */
  let pressed: string | null = null;
  let timer = 0;
  let hiddenAt = -Infinity;
  let pointer: { x: number; y: number } | null = null;

  // A page draws itself anew under a resting pointer: the tip moves to the control drawn in the
  // old one's place, or goes with it.
  const redrawn = new MutationObserver(() => {
    if (!on || (on.isConnected && on.dataset.tip === box.firstChild?.textContent)) return;
    const again = on.isConnected ? tipped(on) : under();
    if (again) show(again, false);
    else hide();
  });
  const under = () => (pointer ? tipped(document.elementFromPoint(pointer.x, pointer.y)) : null);

  const hide = () => {
    window.clearTimeout(timer);
    redrawn.disconnect();
    on = null;
    if (box.hidden) return;
    box.hidden = true;
    hiddenAt = performance.now();
  };

  const show = (control: HTMLElement, first: boolean) => {
    window.clearTimeout(timer);
    on = control;
    const { tip: words = "", tipKey: key } = control.dataset;
    box.replaceChildren(words, ...(key ? [el("kbd", {}, key)] : []));
    box.classList.toggle("first", first);
    box.hidden = false;
    // Under the control's middle, over it when there is no room, kept inside the window.
    const place = control.getBoundingClientRect();
    const left = place.left + place.width / 2 - box.offsetWidth / 2;
    const below = place.bottom + 6;
    const top = below + box.offsetHeight + 8 > window.innerHeight ? place.top - 6 - box.offsetHeight : below;
    box.style.left = `${Math.max(8, Math.min(left, window.innerWidth - box.offsetWidth - 8))}px`;
    box.style.top = `${Math.max(8, top)}px`;
    redrawn.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["data-tip"] });
  };

  document.addEventListener("pointerover", (event) => {
    if (event.pointerType === "touch") return;
    pointer = { x: event.clientX, y: event.clientY };
    const control = tipped(event.target);
    if (control && control === on) return;
    const last = box.hidden ? performance.now() - hiddenAt : 0;
    hide();
    if (!control) {
      pressed = null;
      return;
    }
    if (control.dataset.tip === pressed) return;
    pressed = null;
    on = control;
    const wait = tipWait({ words: !!control.textContent?.trim(), disabled: control.matches(":disabled") }, last);
    if (wait === 0) show(control, false);
    else
      timer = window.setTimeout(() => {
        const now = control.isConnected ? control : under();
        if (now) show(now, true);
        else hide();
      }, wait);
  });
  document.addEventListener("pointermove", (event) => {
    pointer = { x: event.clientX, y: event.clientY };
  });
  document.documentElement.addEventListener("pointerleave", () => {
    pointer = null;
    pressed = null;
    hide();
  });
  document.addEventListener(
    "pointerdown",
    (event) => {
      pressed = tipped(event.target)?.dataset.tip ?? null;
      hide();
    },
    true,
  );
  document.addEventListener(
    "scroll",
    (event) => {
      if (on && event.target instanceof Node && event.target.contains(on)) hide();
    },
    true,
  );
  window.addEventListener("blur", hide);
  window.addEventListener("resize", hide);

  // Tab brings a control's tip with it; focus given any other way (a menu closing) does not.
  let tabbed = false;
  document.addEventListener(
    "keydown",
    (event) => {
      tabbed = event.key === "Tab";
      hide();
    },
    true,
  );
  document.addEventListener("focusin", (event) => {
    const control = tabbed ? tipped(event.target) : null;
    tabbed = false;
    if (control) show(control, true);
  });
}
