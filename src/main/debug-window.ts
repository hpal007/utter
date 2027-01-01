/**
 * The debug window's entry: its one page under a bar with its name, the keys sheet, and the
 * appearance chosen in settings.toml.
 */
import "../overlay/tokens.css";
import "../overlay/motion.css";
import "./Main.css";
import "../overlay/button.css";
import "./motion.css";
import { followTheme } from "../overlay/look";
import { DebugPage } from "./debug";
import { el, fill } from "./el";
import { KeysSheet, typing } from "./keys";

const root = document.getElementById("root");
if (!root) throw new Error("debug.html has no #root");
// The Mac's window buttons sit at the bar's left end (`Main.css`).
if (navigator.userAgent.includes("Mac")) document.documentElement.dataset.os = "macos";

const page = new DebugPage();
const sheet = new KeysSheet();

fill(
  root,
  el(
    "header",
    { class: "top", "data-tauri-drag-region": true },
    el("strong", { class: "window-name", "data-tauri-drag-region": true }, "Utter debug"),
    el("span", { class: "grow", "data-tauri-drag-region": true }),
  ),
  el("main", { class: "body" }, page.root),
  sheet.root,
);

document.addEventListener("keydown", (event) => {
  if (sheet.open) {
    if (event.key === "Escape" || event.key === "F1") {
      event.preventDefault();
      sheet.close();
    }
    return;
  }
  if (event.key === "F1") {
    event.preventDefault();
    sheet.show(page);
    return;
  }
  if (typing()) return;
  // A button with the focus keeps Space and Enter.
  if ((event.key === " " || event.key === "Enter") && document.activeElement instanceof HTMLButtonElement) return;
  if (page.key(event)) event.preventDefault();
});

page.shown();
// The theme in settings.toml, and each change to it, at once.
followTheme();
window.addEventListener("focus", () => page.focused());
