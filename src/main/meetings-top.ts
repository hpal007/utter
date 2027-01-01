/**
 * The top of the Meetings page: the day in a heading (how many calls today and when the next one
 * is, or the clock while one records) with Record under it, and beside it up to three papers
 * standing on the section's bottom line: the calls after the next one, what the last call came
 * to, and the time in calls on each of the last seven days. A paper with nothing to say is left
 * out. What each says is worked out in `dayTop` (`meetings.ts`).
 */
import { el, type Child } from "./el";
import type { DayTop } from "./meetings";
import "./meetings-top.css";

/** How tall the longest day's bar is, in pixels. */
const BAR = 54;

/** The section, for `top`; `action` is its button (Record, or back to the call recording). */
export function meetingsTop(top: DayTop, action: HTMLElement): HTMLElement {
  action.classList.add("btn", "main", "day-button");
  return el(
    "section",
    { class: "day", "aria-label": "Today" },
    el(
      "div",
      { class: "day-say" },
      el("h2", { class: "day-title" }, top.title, top.second ? " " : null, top.second ? el("span", { class: "day-second" }, top.second) : null),
      top.line ? el("p", { class: "day-line" }, top.line) : null,
      action,
    ),
    el("div", { class: "day-papers" }, after(top.after), last(top.last), week(top.week)),
  );
}

/** A cut paper: its title, and what stands at the title's right. */
export function paper(kind: string, title: string, beside: string | null, ...children: Child[]): HTMLElement {
  return el("div", { class: `paper ${kind}`, role: "group", "aria-label": title }, el("h3", {}, title, beside ? el("span", {}, beside) : null), ...children);
}

function after(calls: DayTop["after"]): Child {
  if (calls.length === 0) return null;
  const rows = calls.map((call) => el("li", {}, el("span", { class: "after-time" }, call.time), el("span", { class: "after-what" }, el("b", {}, call.title), call.line ? el("span", {}, call.line) : null)));
  return paper("paper-after", "After that", null, el("ol", { class: "after" }, ...rows));
}

function last(call: DayTop["last"]): Child {
  if (!call) return null;
  return paper("paper-last", "Last call", call.when, el("p", { class: "last-title" }, call.title), el("p", { class: "last-gist" }, call.gist));
}

function week(days: DayTop["week"]): Child {
  if (!days) return null;
  return paper("paper-week", "Last 7 days", days.said, bars(days.days.map((day) => ({ ...day, over: day.clock }))));
}

/** A bar for each day, its figure (`over`) above it and its name under it. */
export function bars(days: { name: string; today: boolean; share: number; over: string }[]): HTMLElement {
  const drawn = days.map((day) => {
    const bar = el("i", { "aria-hidden": "true" });
    bar.style.height = `${day.share > 0 ? Math.max(4, Math.round(day.share * BAR)) : 1}px`;
    return el("li", { class: day.today ? "today" : undefined }, el("small", {}, day.over), bar, el("span", {}, day.name));
  });
  return el("ol", { class: "bars" }, ...drawn);
}
