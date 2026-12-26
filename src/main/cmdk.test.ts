import { describe, expect, it } from "vitest";
import {
  arrange,
  excerpt,
  pieces,
  matches,
  recordedMs,
  wordsOf,
  type Item,
} from "./cmdk";

const item = (
  group: Item["group"],
  title: string,
  extra: Partial<Item> = {},
): Item => ({ group, icon: [], title, run: () => {}, ...extra });

describe("⌘K", () => {
  it("finds an item only when every typed word is in it, whatever the case", () => {
    const start = item("Actions", "Start a meeting", {
      sub: "Records both sides of a call",
      also: "record call",
    });
    expect(matches(start, wordsOf("REC  call"))).toBe(true);
    expect(matches(start, wordsOf("record notes"))).toBe(false);
  });

  it("shows the groups in order, at most four each, and with nothing typed the actions then the newest of each kind", () => {
    const items = [
      item("Settings", "Microphone"),
      ...[1, 2, 3, 4, 5].map((n) => item("Meetings", `Meeting ${n}`)),
      item("Actions", "Start a meeting"),
    ];
    expect(arrange(items, true).map((found) => found.title)).toEqual([
      "Start a meeting",
      "Meeting 1",
      "Meeting 2",
      "Meeting 3",
      "Meeting 4",
      "Microphone",
    ]);

    // The newest two meetings and the newest two dictations, however many dictations are newer.
    const recent = [
      ...[10, 20, 30].map((at) => item("Recent", `meeting ${at}`, { at, kind: "meeting" })),
      ...[40, 50, 60].map((at) => item("Recent", `dictation ${at}`, { at, kind: "dictation" })),
    ];
    expect(
      arrange([...recent, item("Actions", "Add to today's note")], false).map(
        (found) => found.title,
      ),
    ).toEqual(["Add to today's note", "dictation 60", "dictation 50", "meeting 30", "meeting 20"]);
  });

  it("cuts the text where the typed words are, whatever their case", () => {
    expect(pieces("Lake Boat, boat (a+b)", ["boat", "a+b"])).toEqual([
      { text: "Lake ", hit: false },
      { text: "Boat", hit: true },
      { text: ", ", hit: false },
      { text: "boat", hit: true },
      { text: " (", hit: false },
      { text: "a+b", hit: true },
      { text: ")", hit: false },
    ]);
  });

  it("lines up a match past a dictation's first line, and leaves one near its start", () => {
    const long = `${"word ".repeat(20)}and then the boat papers came back`;
    expect(excerpt(long, ["boat"])).toMatch(/^….*boat papers came back…$/);
    expect(excerpt("the boat papers", ["boat"])).toBeNull();
  });

  it("reads a dictation's local time", () => {
    expect(recordedMs("2026-11-13 11:27")).toBe(
      new Date(2026, 10, 13, 11, 27).getTime(),
    );
  });
});
