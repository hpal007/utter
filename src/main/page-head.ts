/**
 * The header a page or a section of Settings opens with: its title, one gray line under it (what the page is for,
 * or a meeting's day, time and length), and the page's buttons at the right, level with the
 * title. Meetings and Dictation open on a top of their own (`meetings-top.ts`, `history-top.ts`).
 */
import { el, type Child } from "./el";
import "./page-head.css";

export function pageHead(title: Child, purpose: Child | Child[] | null, ...actions: Child[]): HTMLElement {
  const line = purpose === null ? null : el("p", { class: "page-purpose" }, ...(Array.isArray(purpose) ? purpose : [purpose]));
  const shown = actions.filter(Boolean);
  return el(
    "header",
    { class: "page-head" },
    el("div", { class: "page-titles" }, el("h1", {}, title), line),
    shown.length > 0 ? el("div", { class: "page-actions" }, ...shown) : null,
  );
}
