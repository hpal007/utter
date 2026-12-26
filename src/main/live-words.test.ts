import { describe, expect, it } from "vitest";
import { stateLine } from "./live-page";
import { advance, LiveWords, parts, type Run } from "./live-words";
import type { Live } from "./meetings";

const call = (more: Partial<Live> = {}): Live => ({
  id: "m1", title: "Release check", app: "Zoom", seconds: 0, toldAt: 0, phase: "recording", failure: null, lines: [], saying: { you: "", them: "" }, warnings: [], off: null, notes: [], you: [], them: [], ...more,
});
const line = (text: string, you = false) => ({ you, at: 1, text, name: null });

describe("the words of a live call", () => {
  it("come at a steady pace while they arrive in bursts, never stopping or hopping", () => {
    const run: Run = { text: "", shown: 0, dark: 0, pace: 0 };
    const words = "the build is ready but nobody has signed it off yet so it waits".split(" ");
    const steps: number[] = [];
    for (let frame = 0; frame < words.length * 23; frame++) {
      if (frame % 23 === 0) run.text = words.slice(0, frame / 23 + 1).join(" ");
      const before = run.shown;
      advance(run, 1 / 60, false);
      if (frame > 60) steps.push(run.shown - before);
    }
    expect(Math.min(...steps)).toBeGreaterThan(0);
    expect(Math.max(...steps)).toBeLessThan(0.6);
  });

  it("go on from where they had come to once the line is said, to its end", () => {
    const words = new LiveWords();
    words.open(0);
    words.sync(call({ saying: { you: "", them: "The build is" } }), 1000);
    for (let i = 0; i < 20; i++) advance(words.runs.get("them")!, 1 / 60, false);
    const shown = words.runs.get("them")!.shown;
    expect(shown).toBeGreaterThan(0);
    words.sync(call({ lines: [line("The build is ready.")] }), 1100);
    expect([...words.runs.keys()]).toEqual(["0"]);
    const run = words.runs.get("0")!;
    expect(run.shown).toBe(shown);
    for (let i = 0; i < 180; i++) advance(run, 1 / 60, true);
    expect(run.dark).toBe("The build is ready.".length);
  });

  it("never cut a Hindi letter in two, wherever the words have come to", () => {
    const text = "हाँ, स्थिति की क्षमता ठीक है";
    const whole = ["हाँ", ",", " ", "स्थि", "ति", " ", "की", " ", "क्ष", "म", "ता", " ", "ठी", "क", " ", "है"];
    const starts = whole.map((_, i) => whole.slice(0, i).join("").length);
    for (let dark = 0; dark <= text.length; dark += 0.5) {
      const now = parts(text, dark, Math.min(text.length, dark + 5));
      expect(now.dark + now.fading.map((one) => one.letter).join("") + now.unseen).toBe(text);
      for (const { at, letter } of now.fading) expect(whole[starts.indexOf(at)]).toBe(letter);
    }
    expect(parts(text, text.length, text.length)).toEqual({ dark: text, fading: [], unseen: "" });
  });

  it("are shown at once when they were said before the page opened", () => {
    const words = new LiveWords();
    words.open(0);
    words.sync(call(), 10);
    words.sync(call({ lines: [line("One"), line("Two", true)] }), 100);
    expect(words.runs.size).toBe(0);
    words.sync(call({ lines: [line("One"), line("Two", true), line("Three")] }), 2000);
    expect([...words.runs.keys()]).toEqual(["2"]);
    // Away on the list and back: what was said meanwhile is not played.
    words.open(9000);
    words.sync(call({ lines: [line("One"), line("Two", true), line("Three"), line("Four")] }), 9001);
    expect(words.runs.size).toBe(0);
  });
});

describe("the line under a call's name", () => {
  it("says what is happening to it", () => {
    expect(stateLine(call())).toBe("Recording, on Zoom");
    expect(stateLine(call({ app: null }))).toBe("Recording");
    expect(stateLine(call({ phase: "transcribing" }))).toContain("Transcribing");
    expect(stateLine(call({ phase: "failed", failure: "The recording is silent." }))).toBe("The recording is silent.");
  });
});
