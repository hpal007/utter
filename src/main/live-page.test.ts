/** The live transcript's rows: which are drawn again when words arrive, and which stay. */
import { expect, test } from "vitest";
import { turnSign, turnsOf } from "./live-page";

const line = (you: boolean, text: string, at = 1) => ({ you, at, text, name: null });
const signs = (live: Parameters<typeof turnsOf>[0]) => turnsOf(live).map(turnSign);

test("words being said change no row", () => {
  const lines = [line(true, "Hello"), line(false, "Hi")];
  const before = signs({ lines, saying: { you: "so", them: "" } });
  expect(signs({ lines, saying: { you: "so the plan is", them: "" } })).toEqual(before);
});

test("a line said to its end changes only the last row", () => {
  const lines = [line(true, "Hello"), line(false, "Hi")];
  const before = signs({ lines, saying: { you: "so", them: "" } });
  const after = signs({ lines: [...lines, line(true, "So the plan.", 4)], saying: { you: "", them: "" } });
  expect(after.slice(0, 2)).toEqual(before.slice(0, 2));
  expect(after[2]).not.toBe(before[2]);
});

test("a speaker is named once for lines one after another", () => {
  const live = { lines: [line(false, "One"), line(false, "Two")], saying: { you: "", them: "three" } };
  expect(turnsOf(live).map((turn) => turn.same)).toEqual([false, true, true]);
});
