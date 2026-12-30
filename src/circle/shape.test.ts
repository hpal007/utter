/** Tests for the circle's motion and bars (`shape.ts`). */
import { describe, expect, it } from "vitest";
import { BARS, DROP, MEETING_BARS, RISE, SIZE, barHeight, barPixels, drop, grey, spring, type Spring } from "./shape";

const every = Array.from({ length: BARS }, (_, index) => index);

/** Where a spring is at each 60th of a second, from `from` to `goal`. */
function path(from: number, goal: number, how: Spring): number[] {
  const one = { at: from, speed: 0 };
  return Array.from({ length: 60 }, () => {
    spring(one, goal, how, 1 / 60);
    return one.at;
  });
}

describe("the circle's motion", () => {
  it("rises quickly, a little past its place, and settles", () => {
    const up = path(0, 1, RISE);
    expect(up[9]).toBeGreaterThan(0.9);
    expect(Math.max(...up)).toBeGreaterThan(1.02);
    expect(Math.max(...up)).toBeLessThan(1.08);
    expect(up.at(-1)).toBe(1);
  });

  it("drops off the screen with no bounce before its window hides", () => {
    const down = path(1, 0, DROP);
    expect(Math.min(...down)).toBeGreaterThan(-0.005);
    // `circle.rs` hides the window after half a second.
    expect(down[29]).toBeLessThan(0.01);
    expect(drop(0, 86)).toBeGreaterThan(86 + SIZE);
    expect(drop(1, 86)).toBe(0);
  });

  it("turns round with no jump when the key is let go early", () => {
    const one = { at: 0, speed: 0 };
    for (let frame = 0; frame < 5; frame += 1) spring(one, 1, RISE, 1 / 60);
    const before = one.at;
    spring(one, 0, DROP, 1 / 60);
    expect(Math.abs(one.at - before)).toBeLessThan(0.15);
  });
});

describe("the circle's bars", () => {
  it("are grey while held and white once locked", () => {
    expect(grey(0)).toBe(142);
    expect(grey(1)).toBe(255);
    expect(grey(1.05)).toBe(255);
  });

  it("stay inside the circle for the loudest voice, and rest small", () => {
    const times = Array.from({ length: 400 }, (_, step) => step / 40);
    for (const index of every) {
      const across = Math.abs(index - 2) * 6 + 1.5;
      const tallest = Math.max(...times.map((time) => barHeight(index, 1, time)));
      expect(Math.hypot(across, tallest / 2)).toBeLessThan(SIZE / 2 - 4);
      expect(barHeight(index, 0, 3)).toBe(4);
    }
  });

  it("keep clear of a meeting's clock", () => {
    // The clock's line starts 21 up from the circle's bottom (`Circle.css`).
    const under = (barHeight(2, 1, 0.2) / 2) * MEETING_BARS.size - MEETING_BARS.rise;
    expect(under).toBeLessThan(SIZE / 2 - 21);
  });

  it("fill whole pixels, evenly apart and centred, at every scale", () => {
    for (const scale of [1, 1.25, 1.5, 1.75, 2, 2.5, 3]) {
      const bars = every.map((index) => barPixels(index, scale));
      for (const { left, width } of bars) expect([left, width].every(Number.isInteger)).toBe(true);
      const gaps = bars.slice(1).map((bar, index) => bar.left - bars[index].left);
      expect(new Set(gaps).size).toBe(1);
      const end = bars[BARS - 1].left + bars[BARS - 1].width;
      expect(Math.abs(bars[0].left - (SIZE * scale - end))).toBeLessThanOrEqual(1);
    }
  });
});
