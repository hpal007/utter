/**
 * What the top of the Dictation page makes of Utter's answers: the words dictated today and this
 * week, your speed, how soon text appears and how much ran on this computer, the apps you dictate
 * in most and the dictations of the last seven days. No DOM, so it is tested.
 */
import type { InsightsInfo_Serialize as InsightsInfo } from "../bindings";
import { THIS_COMPUTER } from "./choices";
import { WEEKDAYS } from "./meetings";

/** How many apps the paper names. */
const APPS = 5;

/** The page's top as drawn. `share` is 0 to 1, of the longest bar beside it. */
export interface DictationTop {
  title: string;
  /** The heading's second half, in grey. */
  second: string | null;
  line: string | null;
  /** The apps dictated in most; none when nothing was dictated. */
  apps: { name: string; bundleId: string | null; percent: number; share: number }[];
  /** The last seven days, today last; `null` when they hold no dictation. */
  week: { said: string; days: { name: string; today: boolean; share: number; count: number }[] } | null;
}

type Stats = Pick<InsightsInfo, "empty" | "today" | "week" | "topApps" | "latency" | "wordsPerMinute" | "localPercent" | "activity">;

/**
 * The top for the `stats` answer (`null` while it is not answered); `holdKey` is the key that
 * dictates, said when nothing was dictated yet. A figure with nothing to show is left out. The
 * speed, the wait, the share on this computer and the apps are over all of History.
 */
export function dictationTop(stats: Stats | null, holdKey: string | null): DictationTop {
  const bare = { second: null, line: null, apps: [], week: null };
  if (!stats) return { ...bare, title: "Dictation" };
  if (stats.empty) {
    return { ...bare, title: "Nothing dictated yet", line: holdKey ? `Hold ${holdKey} and speak in any app.` : null };
  }
  const today = stats.today.words;
  const week = stats.week.words;
  // End of speech to text typed: every timed stage added up (`total_ms`), at its median.
  const ready = stats.latency.find((stage) => stage.stage === "Total");
  const most = Math.max(1, ...stats.topApps.map((app) => app.percent));
  return {
    title: today > 0 ? `${wordsSaid(today)} today` : "No words yet today",
    // The same number twice says nothing.
    second: week > today ? `${week.toLocaleString("en-US")} this week` : null,
    line: [
      stats.wordsPerMinute === null ? null : `${stats.wordsPerMinute} words a minute`,
      ready ? `text in ${secondsSaid(ready.p50Ms)}` : null,
      `${stats.localPercent}% on ${THIS_COMPUTER.replace("This", "this")}`,
    ]
      .filter(Boolean)
      .join(" · "),
    apps: stats.topApps.slice(0, APPS).map((app) => ({ name: app.name, bundleId: app.bundleId, percent: app.percent, share: app.percent / most })),
    week: lastSevenDays(stats.activity),
  };
}

/** The strip's last seven days: it ends today. */
function lastSevenDays(activity: Stats["activity"]): DictationTop["week"] {
  const days = activity.slice(-7);
  const total = days.reduce((sum, day) => sum + day.count, 0);
  if (total === 0) return null;
  const most = Math.max(...days.map((day) => day.count));
  return {
    said: `${total.toLocaleString("en-US")} ${total === 1 ? "dictation" : "dictations"}`,
    days: days.map((day, index) => ({
      // Noon, so no clock change moves the day.
      name: WEEKDAYS[new Date(`${day.date}T12:00`).getDay()],
      today: index === days.length - 1,
      share: day.count / most,
      count: day.count,
    })),
  };
}

/** "1,240 words", "1 word". */
export function wordsSaid(words: number): string {
  return `${words.toLocaleString("en-US")} ${words === 1 ? "word" : "words"}`;
}

/** A wait in seconds: "0.4 s", or whole seconds from 10. */
export function secondsSaid(ms: number): string {
  const seconds = ms / 1000;
  return seconds < 10 ? `${seconds.toFixed(1)} s` : `${Math.round(seconds)} s`;
}
