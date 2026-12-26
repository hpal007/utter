/**
 * The top of the Dictation page, laid out as the Meetings page's (`meetings-top.ts`): the words
 * dictated today and this week in a heading over a line on how it goes, and beside it two papers,
 * a small one with the apps dictated in most, by their icons, and the dictations of the last seven days. A paper with nothing to
 * say is left out. What each says is worked out in `dictationTop` (`history-stats.ts`).
 */
import { appMark } from "./app-icon";
import { el, type Child } from "./el";
import type { DictationTop } from "./history-stats";
import { bars, paper } from "./meetings-top";
import "./history-top.css";

/** The section's two parts, for `top`; the page keeps the section itself across redraws. */
export function historyTop(top: DictationTop): HTMLElement[] {
  return [
    el(
      "div",
      { class: "day-say" },
      el("h1", { class: "day-title" }, top.title, top.second ? " " : null, top.second ? el("span", { class: "day-second" }, top.second) : null),
      top.line ? el("p", { class: "day-line" }, top.line) : null,
    ),
    el("div", { class: "day-papers" }, apps(top.apps), week(top.week)),
  ];
}

function apps(used: DictationTop["apps"]): Child {
  if (used.length === 0) return null;
  const rows = used.map((app) => {
    const bar = el("i");
    bar.style.width = `${app.share * 100}%`;
    return el("li", {}, appMark(app.name, app.bundleId), el("span", { class: "app-track", "aria-hidden": "true" }, bar), el("small", {}, `${app.percent}%`));
  });
  return paper("paper-apps", "Where you dictate", null, el("ol", { class: "app-bars" }, ...rows));
}

function week(days: DictationTop["week"]): Child {
  if (!days) return null;
  return paper("paper-week", "Last 7 days", days.said, bars(days.days.map((day) => ({ ...day, over: day.count > 0 ? String(day.count) : "" }))));
}
