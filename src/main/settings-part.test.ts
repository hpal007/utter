import { describe, expect, it } from "vitest";
import { sectionRead } from "./settings-part";

describe("the section of Settings being read", () => {
  // The last two titles never come to the top of a page that scrolls 1000.
  const titles = [-50, 400, 800, 1100, 1300];

  it("is the last whose title has come to the top", () => {
    expect(sectionRead(titles, 0, 1000)).toBe(0);
    expect(sectionRead(titles, 399, 1000)).toBe(1);
    expect(sectionRead(titles, 398, 1000)).toBe(0);
    expect(sectionRead(titles, 800, 1000)).toBe(2);
  });

  it("comes to each of the last ones in turn, the last at the end", () => {
    expect(sectionRead(titles, 898, 1000)).toBe(2);
    expect(sectionRead(titles, 900, 1000)).toBe(3);
    expect(sectionRead(titles, 998, 1000)).toBe(3);
    expect(sectionRead(titles, 1000, 1000)).toBe(4);
  });

  it("is the first when nothing scrolls", () => {
    expect(sectionRead(titles, 0, 0)).toBe(0);
  });
});
