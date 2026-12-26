/** Tests for what the Dictation page makes of Utter's answers (`dictations.ts`). */
import { describe, expect, it } from "vitest";
import type { HistoryEntry_Serialize as HistoryEntry } from "../bindings";
import {
  byDay,
  dayName,
  days,
  details,
  keepSelected,
  modelShown,
  shortModel,
  spoken,
} from "./dictations";

const row = (id: string, recorded: string, more: Partial<HistoryEntry> = {}): HistoryEntry => ({
  id,
  recordedMs: 0,
  recorded,
  text: "Send the deck today.",
  quotes: [],
  failure: null,
  app: null,
  bundleId: null,
  marks: [],
  durationMs: null,
  stages: [],
  totalMs: null,
  provenance: [],
  speechModel: null,
  cleanupModel: null,
  hasAudio: true,
  noAudio: null,
  cleanupChanged: false,
  finalTextIsRaw: false,
  corrected: false,
  selected: null,
  cleaning: false,
  canRetry: false,
  canCleanAgain: true,
  ...more,
});

const known = { today: "2026-11-13", yesterday: "2026-11-12" };

describe("days", () => {
  it("names today, yesterday, this year's days and another year's", () => {
    expect(dayName("2026-11-13", known)).toBe("Today");
    expect(dayName("2026-11-12", known)).toBe("Yesterday");
    expect(dayName("2026-11-02", known)).toBe("2 Nov");
    expect(dayName("2025-12-31", known)).toBe("31 Dec 2025");
    expect(dayName("not a date", known)).toBe("not a date");
  });

  it("takes yesterday across a month's end", () => {
    expect(days(new Date(2026, 10, 1, 9, 0))).toEqual({ today: "2026-11-01", yesterday: "2026-10-31" });
  });

  it("puts the rows under their days, newest first", () => {
    const groups = byDay(
      [row("a", "2026-11-13 11:27"), row("b", "2026-11-13 09:02"), row("c", "2026-11-10 17:36")],
      known,
    );
    expect(groups.map((group) => [group.day, group.rows.map((r) => r.id)])).toEqual([
      ["Today", ["a", "b"]],
      ["10 Nov", ["c"]],
    ]);
  });
});

describe("what is said of a dictation", () => {
  it("says how long it was spoken", () => {
    expect(spoken(row("a", "", { durationMs: 4_000 }))).toBe("4 s spoken");
    expect(spoken(row("a", ""))).toBe("");
  });

  it("shortens the cleanup models' names", () => {
    expect(shortModel("Utter dictation cleanup Gemma v4-rules (local)")).toBe("Gemma v4-rules (local)");
    expect(shortModel("Utter dictation cleanup (LFM3)")).toBe("LFM3");
    expect(shortModel("Utter dictation cleanup")).toBe("Utter dictation cleanup");
    expect(shortModel("Nemotron")).toBe("Nemotron");
  });

  it("names a model and where it ran", () => {
    expect(modelShown({ name: "Nemotron", device: "this Mac" })).toBe("Nemotron · on this Mac");
    expect(modelShown({ name: "Utter dictation cleanup Gemma v4-rules (local)", device: "this Mac" })).toBe(
      "Gemma v4-rules · on this Mac",
    );
    expect(modelShown({ name: "anthropic · claude-haiku", device: null })).toBe("anthropic · claude-haiku");
    expect(modelShown(null)).toBe("");
  });

  it("lists the models, the time taken, then a correction and a failure", () => {
    const entry = row("a", "", {
      failure: "No speech heard",
      speechModel: { name: "Nemotron", device: "this Mac" },
      totalMs: 591,
    });
    const shown = { entry, changes: [], heard: "", cleaned: "", corrected: "Send the deck now.", recording: null };
    expect(details(entry, shown)).toEqual([
      { label: "Speech model", value: "Nemotron · on this Mac" },
      { label: "Cleanup", value: "None" },
      { label: "Time taken", value: "0.6 s" },
      { label: "Corrected", value: "Send the deck now." },
      { label: "Failed", value: "No speech heard", problem: true },
    ]);
    expect(details(row("b", ""), null).map((detail) => detail.label)).toEqual([
      "Speech model",
      "Cleanup",
      "Time taken",
    ]);
  });
});

describe("a dictation whose audio was deleted", () => {
  it("says so in its details, its words kept", () => {
    const entry = row("a", "", { hasAudio: false, noAudio: "Audio deleted after 30 days" });
    expect(details(entry, null).at(-1)).toEqual({ label: "Audio", value: "Audio deleted after 30 days", unknown: true });
    expect(entry.text).toBe("Send the deck today.");
  });
});

describe("the row selected as rows come in", () => {
  const before = [row("b", ""), row("c", ""), row("d", "")];

  it("stays on the newest, so a dictation made since comes in selected", () => {
    expect(keepSelected(before, 0, [row("a", ""), ...before])).toBe(0);
  });

  it("stays on the same dictation below the newest", () => {
    expect(keepSelected(before, 1, [row("a", ""), ...before])).toBe(2);
  });

  it("stays in place when its dictation is gone, and on none when none are left", () => {
    expect(keepSelected(before, 2, [row("b", ""), row("c", "")])).toBe(1);
    expect(keepSelected(before, 1, [])).toBe(-1);
  });
});
