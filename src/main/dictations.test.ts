/** Tests for what the Dictation page makes of Utter's answers (`dictations.ts`). */
import { describe, expect, it } from "vitest";
import type { DictationDetail_Serialize as DictationDetail, HistoryEntry_Serialize as HistoryEntry } from "../bindings";
import {
  byDay,
  dayName,
  days,
  fixes,
  foldLine,
  keepSelected,
  made,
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

  it("says how it was made, leaving out what is not known", () => {
    const speechModel = { name: "Nemotron", device: "this Mac" };
    const cleanupModel = { name: "Utter dictation cleanup Gemma v4-rules (local)", device: "this Mac" };
    expect(made(row("a", "", { speechModel, cleanupModel, totalMs: 591 }))).toBe("Heard by Nemotron, cleaned by Gemma v4-rules, in 0.6 s.");
    expect(made(row("a", "", { speechModel }))).toBe("Heard by Nemotron.");
    expect(made(row("a", "", { totalMs: 591 }))).toBe("Done in 0.6 s.");
    expect(made(row("a", ""))).toBe("");
  });

  it("says its audio was deleted, its words kept", () => {
    const entry = row("a", "", { hasAudio: false, noAudio: "Audio deleted after 30 days", speechModel: { name: "Nemotron", device: null } });
    expect(made(entry)).toBe("Heard by Nemotron. Audio deleted after 30 days.");
    expect(entry.text).toBe("Send the deck today.");
  });
});

describe("the line that opens on what cleanup did", () => {
  const changes: DictationDetail["changes"] = [
    { kind: "deleted", text: "um" },
    { kind: "equal", text: "Send the deck" },
    { kind: "deleted", text: "tomorrow no" },
    { kind: "inserted", text: "today." },
  ];
  const whole = (entry: HistoryEntry, runs = changes): DictationDetail => ({ entry, changes: runs, heard: "", cleaned: "", corrected: null, recording: null });

  it("counts words taken out and put in side by side as one", () => {
    expect(fixes(changes)).toBe(2);
    expect(fixes([{ kind: "equal", text: "Send" }])).toBe(0);
  });

  it("says how many things were fixed, or that nothing was", () => {
    const entry = row("a", "", { cleanupChanged: true });
    expect(foldLine(entry, whole(entry))).toBe("Cleanup fixed 2 things");
    expect(foldLine(entry, whole(entry, changes.slice(0, 2)))).toBe("Cleanup fixed 1 thing");
    expect(foldLine(entry, null)).toBe("What cleanup fixed");
    expect(foldLine(row("a", ""), null)).toBe("Cleanup changed nothing");
  });

  it("never says cleanup fixed what was not used, or what it never saw", () => {
    const raw = row("a", "", { cleanupChanged: true, finalTextIsRaw: true });
    expect(foldLine(raw, whole(raw))).toBe("What cleanup suggested, not used");
    const failed = row("a", "", { failure: "No speech heard" });
    expect(foldLine(failed, whole(failed, []))).toBe("How it was heard");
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
