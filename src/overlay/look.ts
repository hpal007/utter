/** The overlay's look: theme and which edge it grows from, as `<html>` attributes the CSS reads. */
import { commands, events, type OverlayLook } from "../bindings";

/** The `localStorage` key holding the last look. */
const STORAGE_KEY = "utter.look";

/**
 * Sets the attributes tokens.css and Overlay.css read on `<html>`: `data-theme` (none for
 * System), `data-down`: `top` in the screen's upper half, where the panel grows
 * down from the window's top edge, else `bottom`; and `data-stand`, whether a dictation's or a
 * meeting's pill stands up there (on a side, or in the middle). Kept in `localStorage` so the overlay paints right before Rust answers.
 */
export function applyLook(look: OverlayLook) {
  const root = document.documentElement;
  if (look.appearance === "system") root.removeAttribute("data-theme");
  else root.setAttribute("data-theme", look.appearance);
  root.setAttribute("data-down", look.top ? "top" : "bottom");
  root.setAttribute("data-stand", look.standing ? "true" : "false");
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(look));
  } catch {
    // Storage can be unavailable; the look still applies for this window.
  }
}

/**
 * Keeps a window's `data-theme` (none for System) in line with settings.toml for the page's
 * lifetime: the theme at load, then each change as Rust sends it, from Settings or a terminal.
 */
export function followTheme() {
  const set = (appearance: OverlayLook["appearance"]) => {
    if (appearance === "system") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = appearance;
  };
  void events.overlayLook.listen((event) => set(event.payload.appearance));
  void commands.overlayLook().then((result) => {
    if (result.status === "ok") set(result.data.appearance);
  });
}

/** Applies the last look this webview saw, before the first paint. */
export function applyStoredLook() {
  try {
    const stored = localStorage.getItem(STORAGE_KEY);
    if (stored) applyLook(JSON.parse(stored) as OverlayLook);
  } catch {
    // Nothing stored, or unreadable: System and the default place until Rust answers.
  }
}

/**
 * Keeps the look in line with the settings for the page's lifetime: the look at load, then each
 * change as Rust sends it, with `changed` called once it is applied.
 */
export async function followLook(changed: () => void) {
  void events.overlayLook.listen((event) => {
    applyLook(event.payload);
    changed();
  });
  const result = await commands.overlayLook();
  if (result.status === "ok") applyLook(result.data);
}
