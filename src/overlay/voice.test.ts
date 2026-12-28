/** Tests for the voice's scaling (`voice.ts`). */
import { describe, expect, it } from "vitest";
import { Voice } from "./voice";

/** The level shown after each of `levels`, heard 50 ms apart. */
function shown(levels: number[]): number[] {
  const voice = new Voice();
  return levels.map((level, index) => {
    voice.take(level, index * 50);
    return voice.level;
  });
}

describe("the voice's level", () => {
  it("stays still for a quiet room's own noise", () => {
    expect(Math.max(...shown([0.03, 0.05, 0.02, 0.06, 0.04, 0.05]))).toBe(0);
  });

  it("fills the wave for the loudest of soft speech and of loud", () => {
    expect(shown([0.05, 0.4]).at(-1)).toBe(1);
    expect(shown([0.2, 0.95]).at(-1)).toBe(1);
  });

  it("falls back to nothing between words", () => {
    expect(shown([0.05, 0.6, 0.05]).at(-1)).toBe(0);
  });
});
