/** Tests for the top of the Dictation page (`history-stats.ts`). */
import { describe, expect, it } from "vitest";
import { dictationTop } from "./history-stats";

const day = (date: string, count: number) => ({ date, count, monthStart: false, level: 0 });

const stats = {
  empty: false,
  today: { words: 1240, dictations: 30 },
  week: { words: 9012, dictations: 210 },
  wordsPerMinute: 142,
  localPercent: 100,
  topApps: [
    { name: "Slack", bundleId: "com.tinyspeck.slackmacgap", dictations: 12, percent: 40 },
    { name: "Mail", bundleId: null, dictations: 6, percent: 20 },
  ],
  latency: [
    { stage: "Transcription", engine: null, p50Ms: 250, p90Ms: 400, p95Ms: 450, samples: 30 },
    { stage: "Total", engine: null, p50Ms: 420, p90Ms: 900, p95Ms: 1000, samples: 30 },
  ],
  // 2 Nov 2026 is a Monday; the first day is before the last seven.
  activity: [day("2026-11-02", 99), day("2026-11-03", 4), day("2026-11-04", 0), day("2026-11-05", 8), day("2026-11-06", 0), day("2026-11-07", 0), day("2026-11-08", 0), day("2026-11-09", 2)],
};

describe("the top of the Dictation page", () => {
  it("says today's words, this week's, and what they came to", () => {
    const top = dictationTop(stats, "Right ⌥");
    expect(top.title).toBe("1,240 words today");
    expect(top.second).toBe("9,012 this week");
    // The Total stage's median, end of speech to text typed, is the wait.
    expect(top.line).toBe("142 words a minute · text in 0.4 s · 100% on this Mac");
  });

  it("leaves out the week when it is today's words again, and figures it has no data for", () => {
    const top = dictationTop({ ...stats, week: stats.today, wordsPerMinute: null, latency: [] }, null);
    expect(top.second).toBeNull();
    expect(top.line).toBe("100% on this Mac");
    expect(dictationTop({ ...stats, today: { words: 0, dictations: 0 } }, null).title).toBe("No words yet today");
  });

  it("measures the apps against the one used most", () => {
    expect(dictationTop(stats, null).apps).toEqual([
      { name: "Slack", bundleId: "com.tinyspeck.slackmacgap", percent: 40, share: 1 },
      { name: "Mail", bundleId: null, percent: 20, share: 0.5 },
    ]);
  });

  it("draws the last seven days, today last, and no paper when they are empty", () => {
    const week = dictationTop(stats, null).week;
    expect(week?.said).toBe("14 dictations");
    expect(week?.days.map((one) => one.name)).toEqual(["Tue", "Wed", "Thu", "Fri", "Sat", "Sun", "Mon"]);
    expect(week?.days.map((one) => one.share)).toEqual([0.5, 0, 1, 0, 0, 0, 0.25]);
    expect(week?.days.findIndex((one) => one.today)).toBe(6);
    expect(dictationTop({ ...stats, activity: [day("2026-11-09", 0)] }, null).week).toBeNull();
  });

  it("says how to dictate when nothing was, and only the page's name while Utter does not answer", () => {
    const none = dictationTop({ ...stats, empty: true }, "Right ⌥");
    expect(none).toMatchObject({ title: "Nothing dictated yet", line: "Hold Right ⌥ and speak in any app.", apps: [], week: null });
    expect(dictationTop(null, null)).toMatchObject({ title: "Dictation", line: null });
  });
});
