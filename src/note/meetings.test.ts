import { describe, expect, it } from "vitest";
import { blocks } from "./meetings";

describe("blocks", () => {
  it("keeps each meeting's title, or names it Untitled meeting", () => {
    expect(
      blocks([
        { id: "a", title: "Garden plan", time: "16:08", notes: ["Sort by colour"] },
        { id: "c", title: " ", time: "11:00", notes: ["Lamp flickers"] },
      ]),
    ).toEqual([
      { id: "a", title: "Garden plan", time: "16:08", notes: ["Sort by colour"] },
      { id: "c", title: "Untitled meeting", time: "11:00", notes: ["Lamp flickers"] },
    ]);
  });
});
