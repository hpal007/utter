/** Small DOM helpers for the window. */

/** A child of an element: text (always as text, never markup), a node, or nothing. */
export type Child = Node | string | null | undefined | false;

/**
 * Makes an element with its attributes and children: `el("p", { class: "dim" }, "text")`. A
 * `true` attribute is set empty, a `false` or missing one left off.
 */
export function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attributes: Record<string, string | boolean | undefined> = {},
  ...children: Child[]
): HTMLElementTagNameMap[K] {
  const element = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) {
    if (value === true) element.setAttribute(name, "");
    else if (typeof value === "string") element.setAttribute(name, value);
  }
  for (const child of children) if (child) element.append(child);
  return element;
}

/** Puts `children` in `parent` in place of what it held. */
export function fill(parent: Element, ...children: Child[]) {
  parent.replaceChildren(...children.filter((child): child is Node | string => !!child));
}

/**
 * Runs `draw`, which builds part of the window anew, and puts the keyboard focus back on the same
 * control in what it built: the one with the same name and kind, in the same place among those.
 * A field keeps its caret. Nothing to find, and the focus stays where the drawing left it.
 */
export function keepFocus(draw: () => void) {
  const active = document.activeElement;
  if (!(active instanceof HTMLElement) || active === document.body) {
    draw();
    return;
  }
  const sign = focusSign(active);
  const nth = alike(active.localName, sign).indexOf(active);
  // A button whose words change when pressed (Play to Stop) is found by its names alone, when
  // as many of those are drawn again.
  const named = focusSign(active, false);
  const namedAll = alike(active.localName, named, false);
  const namedNth = namedAll.indexOf(active);
  const field = active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement ? active : null;
  const caret = field ? [field.selectionStart, field.selectionEnd] : null;
  draw();
  if (document.activeElement === active) return;
  // A control moved into the new page is the same one; one made again is found by its sign.
  const nowNamed = alike(active.localName, named, false);
  const again = active.isConnected
    ? active
    : (alike(active.localName, sign)[nth] ?? (nowNamed.length === namedAll.length ? nowNamed[namedNth] : undefined));
  if (!again) return;
  again.focus({ preventScroll: true });
  if (caret && (again instanceof HTMLInputElement || again instanceof HTMLTextAreaElement)) {
    try {
      again.setSelectionRange(caret[0], caret[1]);
    } catch {
      // Some kinds of field (a number, a date) hold no caret.
    }
  }
}

/** What tells a control from the others of its kind: its names, and a button's words. */
function focusSign(control: HTMLElement, withWords = true): string {
  const named = ["id", "role", "aria-label", "name", "type", "placeholder"].map((name) => control.getAttribute(name) ?? "");
  const words = !withWords || control.hasAttribute("aria-label") || control instanceof HTMLInputElement || control instanceof HTMLSelectElement || control instanceof HTMLTextAreaElement ? "" : (control.textContent ?? "").trim().slice(0, 80);
  return [...named, words].join("|");
}

function alike(tag: string, sign: string, withWords = true): HTMLElement[] {
  return [...document.querySelectorAll<HTMLElement>(tag)].filter((control) => focusSign(control, withWords) === sign);
}

/** A button that runs `act` when clicked; `quiet` for the ringed kind beside the white one. */
export function button(label: string, act: () => void, quiet = false): HTMLButtonElement {
  const made = el("button", { type: "button", class: quiet ? "quiet" : undefined }, label);
  made.addEventListener("click", act);
  return made;
}

/** A line icon in the text's colour. */
export function icon(paths: string[]): SVGSVGElement {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  for (const [name, value] of Object.entries({
    class: "icon",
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
  for (const d of paths) {
    const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
    path.setAttribute("d", d);
    svg.append(path);
  }
  return svg;
}
