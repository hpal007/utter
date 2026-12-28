import { describe, expect, it, vi } from "vitest";

vi.mock("./tip.css", () => ({}));
import { tip, tipWait } from "./tip";

describe("tipWait", () => {
  it("waits longer on a control whose words already say what it does", () => {
    expect(tipWait({ words: true, disabled: false }, Infinity)).toBe(600);
    expect(tipWait({ words: false, disabled: false }, Infinity)).toBe(200);
  });
  it("says soon why a control can't be pressed", () => {
    expect(tipWait({ words: true, disabled: true }, Infinity)).toBe(200);
  });
  it("shows the next one along at once, for a moment", () => {
    expect(tipWait({ words: true, disabled: false }, 299)).toBe(0);
    expect(tipWait({ words: true, disabled: false }, 300)).toBe(600);
  });
});

it("leaves the key off a tip without one", () => {
  expect(tip("More")).toEqual({ "data-tip": "More", "data-tip-key": undefined });
});
