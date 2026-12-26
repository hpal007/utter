/**
 * An app shown by its own small icon in place of its name (design/app-icons.html), on
 * Dictation's rows, Meetings' rows and ⌘K's. The name is the icon's hover text and what a
 * screen reader hears; `named` shows it beside the icon too, where there is room. An app this
 * computer has no icon for keeps its name in words.
 */
import { commands } from "../bindings";
import { el, icon } from "./el";
import "./app-icon.css";

/** A pencil: a meeting started by hand, in no app. */
const BY_HAND = "M4 20h4l10-10-4-4L4 16zM13 7l4 4";

/** Icons asked for, by what was asked (a bundle id, or a call app's name): a data URL, or
 * `null` once the app answered it has none. Kept for the window's life. */
const known = new Map<string, string | null>();
const asking = new Map<string, Promise<string | null>>();

function iconFor(app: string): Promise<string | null> {
  const found = asking.get(app);
  if (found) return found;
  const asked = commands
    .appIcon(app)
    .then((bytes) => (bytes && bytes.length > 0 ? `data:image/png;base64,${btoa(String.fromCharCode(...bytes))}` : null))
    .catch(() => null)
    .then((url) => {
      known.set(app, url);
      return url;
    });
  asking.set(app, asked);
  return asked;
}

/**
 * The app `name`, by its icon when one is found for `id` (its bundle id; a meeting has only the
 * name, which is asked instead). Drawn at once with the icon already known, else with the name,
 * which the icon takes the place of once it comes.
 */
export function appMark(name: string, id?: string | null, named = false): HTMLElement {
  const asked = id || name;
  const mark = el("span", { class: "app-mark" });
  const draw = (url: string | null) => {
    if (url === null) return mark.replaceChildren(name);
    const image = el("img", { class: "app-icon", src: url, alt: named ? "" : name, title: name });
    mark.replaceChildren(image, named ? name : "");
  };
  if (known.has(asked)) draw(known.get(asked) ?? null);
  else {
    mark.append(name);
    void iconFor(asked).then(draw);
  }
  return mark;
}

/** A meeting started by hand: a small gray pencil, "By hand" on hover. */
export function byHandMark(): HTMLElement {
  const pencil = icon([BY_HAND]);
  pencil.classList.add("app-icon", "by-hand");
  pencil.setAttribute("role", "img");
  pencil.setAttribute("aria-label", "By hand");
  const tip = document.createElementNS("http://www.w3.org/2000/svg", "title");
  tip.textContent = "By hand";
  pencil.prepend(tip);
  return el("span", { class: "app-mark" }, pencil);
}
