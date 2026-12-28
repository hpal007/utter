/** Tests for how the overlay's U's move (`motion.ts`). */
import { describe, expect, it, vi } from "vitest";
import { LETTERS, ROW } from "./capsule";

vi.stubGlobal("window", { matchMedia: () => ({ matches: false }) });
const { shownOf, voiceLift, writingLift } = await import("./motion");

const every = Array.from({ length: LETTERS }, (_, index) => index);
const times = Array.from({ length: 400 }, (_, step) => step / 40);

describe("the overlay's U's", () => {
  it("shows the middle ones of the line", () => {
    const shown = (count: number) => every.filter((index) => shownOf(index, count) === 1);
    expect(shown(13)).toEqual(every);
    expect(shown(9)).toEqual([2, 3, 4, 5, 6, 7, 8, 9, 10]);
    expect(shown(7)).toEqual([3, 4, 5, 6, 7, 8, 9]);
    expect(shownOf(1, 9)).toBe(0);
  });

  it("stays inside the pill for the loudest voice", () => {
    const furthest = Math.max(...times.flatMap((time) => every.map((index) => Math.abs(voiceLift(index, time)))));
    // The lift in points, half a U with its stroke.
    expect(furthest * 4.2 + 2).toBeLessThan(ROW / 2 - 2);
  });

  it("bobs each U out of step with the next, on top of the wave", () => {
    const steps = every.slice(1).map((index) =>
      Math.max(...times.map((time) => Math.abs(voiceLift(index, time) - voiceLift(index - 1, time)))),
    );
    // The wave alone sets neighbours at most 0.62 apart.
    expect(Math.min(...steps)).toBeGreaterThan(0.65);
  });

  it("runs one ripple along the line while Utter writes", () => {
    const highest = (time: number) =>
      every.reduce((best, index) => (writingLift(index, time) > writingLift(best, time) ? index : best), 0);
    expect(highest(0.35)).toBeLessThan(highest(0.7));
    expect(highest(0.7)).toBeLessThan(highest(1));
  });
});
