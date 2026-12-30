/** The theme the settings say, as an `<html>` attribute the CSS reads. */
import { commands, events, type OverlayLook } from "../bindings";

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
