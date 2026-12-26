/** Tests for what the debug window makes of the app's log (`logs.ts`). */
import { describe, expect, it } from "vitest";
import { areaOf, contains, gap, parseLine, readLines, splitFields, starts, statsRows } from "./logs";

describe("a log line", () => {
  it("is read into its time, level, area, message and fields", () => {
    const entry = parseLine(
      '2026-11-13T05:57:36.392Z  INFO utter_app::dictation: dictation delivered key_up_to_chord_ms=603 id=D0A5 app="Claude Desktop"',
    );
    expect(entry).toMatchObject({
      ms: Date.UTC(2026, 10, 13, 5, 57, 36, 392),
      level: "INFO",
      area: "dictation",
      group: "dictation",
      message: "dictation delivered",
      fields: [
        ["key_up_to_chord_ms", "603"],
        ["id", "D0A5"],
        ["app", "Claude Desktop"],
      ],
    });
    expect(parseLine("thread 'main' panicked")).toBeNull();
  });

  it("names the area and its group by the code that wrote it", () => {
    expect(areaOf("utter_platform::context::macos")).toEqual({ area: "context", group: "dictation" });
    expect(areaOf("utter_app::meeting_live")).toEqual({ area: "meeting_live", group: "meeting" });
    expect(areaOf("utter_app")).toEqual({ area: "app", group: "app" });
  });

  it("keeps a value without quotes whole up to the next field, and shortens long numbers", () => {
    expect(splitFields("mic chosen name=MacBook Pro Microphone level=0.3519398988439325").fields).toEqual([
      ["name", "MacBook Pro Microphone"],
      ["level", "0.352"],
    ]);
  });

  it("keeps a line without a time with the one before it", () => {
    const entries = readLines(["2026-11-13T05:57:36.392Z ERROR utter_app: panicked", "at src/lib.rs:12"]);
    expect(entries).toHaveLength(1);
    expect(entries[0].more).toEqual(["at src/lib.rs:12"]);
    expect(contains(entries[0], "LIB.RS")).toBe(true);
  });

  it("marks what a line starts, and says gaps short", () => {
    expect(starts(parseLine("2026-11-13T05:57:36Z  INFO utter_app::dictation: dictation started")!)).toBe("dictation");
    expect([gap(270), gap(15_100), gap(240_000), gap(7_200_000)]).toEqual(["+0.27s", "+15.1s", "+4m", "+2h"]);
  });
});

describe("the stats", () => {
  it("read as utter debug prints them", () => {
    const stats = {
      empty: false,
      today: { words: 48, dictations: 1 },
      week: { words: 4429, dictations: 110 },
      allTime: { words: 23303, dictations: 789 },
      timeSaved: "6.0 hr",
      streakDays: 1,
      wordsPerMinute: 105,
      localPercent: 100,
      topApps: [{ name: "Claude", bundleId: null, dictations: 639, percent: 81 }],
      latency: [{ stage: "Total", engine: null, p50Ms: 718, p90Ms: 1433, p95Ms: 1800, samples: 789 }],
    };
    const rows = statsRows(stats);
    expect(rows).toContainEqual(["pace", "105 words a minute"]);
    expect(rows).toContainEqual(["latency", "Total p50 718 ms, p90 1433 ms (789 samples)"]);
    expect(statsRows({ ...stats, empty: true })).toEqual([["", "No dictations yet."]]);
  });
});
