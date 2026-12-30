/** Tests for the words shown while a dictation is spoken (`words.ts`). */
import { describe, expect, it } from "vitest";
import { SIZE } from "./shape";
import { ROOM, type Said, follow, pill, room, shade } from "./words";

const make = (word: Said) => word;
const say = (old: Said[], line: string, time: number) => follow(old, line.split(" "), time, make);

describe("the words while speaking", () => {
  it("keep the moment they came when others change around them", () => {
    const first = say([], "Can you move the design?", 1);
    const next = say(first, "Can you please move the design review?", 2);
    expect(next.map((word) => word.text)).toEqual(["Can", "you", "please", "move", "the", "design", "review?"]);
    expect(next.map((word) => word.born >= 2)).toEqual([false, false, true, false, false, false, true]);
  });

  it("are the same word with another capital or mark", () => {
    const [word] = say(say([], "first,", 1), "First.", 2);
    expect(word).toEqual({ text: "First.", born: 1 });
  });

  it("come in one after another, and none waits long", () => {
    const born = say([], "a b c d e f g h i j", 0).map((word) => word.born);
    expect(born[1]).toBeGreaterThan(born[0]);
    expect(Math.max(...born)).toBeLessThan(0.25);
  });

  it("follow a line rewritten, shortened or emptied", () => {
    const line = say([], "I saw the see", 1);
    expect(say(line, "I saw the sea", 2)[3]).toEqual({ text: "sea", born: 2 });
    expect(say(line, "saw", 2)).toEqual([line[1]]);
    expect(follow(line, [], 2, make)).toEqual([]);
  });

  it("turn from grey to white once they have stayed", () => {
    expect(shade(0)).toBe(150);
    expect(shade(0.6)).toBe(150);
    expect(shade(1)).toBe(255);
  });
});

describe("the pill", () => {
  it("is the circle with no words, widens with them, then slides them", () => {
    expect(pill(0)).toEqual({ width: SIZE, open: 0, slid: 0 });
    expect(pill(200)).toEqual({ width: 278, open: 1, slid: 0 });
    expect(pill(ROOM)).toEqual({ width: 440, open: 1, slid: 0 });
    expect(pill(ROOM + 90)).toEqual({ width: 440, open: 1, slid: 90 });
  });

  it("widens smoothly from the circle", () => {
    const widths = Array.from({ length: 200 }, (_, long) => pill(long).width);
    for (const [index, width] of widths.slice(1).entries()) {
      expect(width - widths[index]).toBeGreaterThan(0);
      expect(width - widths[index]).toBeLessThan(2);
    }
  });

  it("does not shrink for a shorter correction, and slides back only past its limit", () => {
    expect(room(200, 180)).toBe(200);
    expect(room(200, 230)).toBe(230);
    expect(room(500, 480)).toBe(480);
    expect(room(500, 300)).toBe(ROOM);
  });
});
