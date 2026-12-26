import { describe, expect, it } from "vitest";
import { firstStep, modelState, nextStep, stepsFor } from "./steps";

describe("onboarding's steps", () => {
  const mac = stepsFor(false);

  it("go in the design's order, Windows without Accessibility and meetings", () => {
    expect(mac).toEqual(["welcome", "microphone", "accessibility", "model", "try", "meetings", "done"]);
    expect(stepsFor(true)).toEqual(["welcome", "microphone", "model", "try", "done"]);
  });

  it("pass over what is already done on the way forward", () => {
    expect(nextStep(mac, "welcome", new Set())).toBe("microphone");
    expect(nextStep(mac, "welcome", new Set(["microphone", "accessibility"]))).toBe("model");
    expect(nextStep(mac, "meetings", new Set())).toBe("done");
  });

  it("open on Welcome the first time, and at the first step not done after", () => {
    expect(firstStep(mac, new Set())).toBe("welcome");
    expect(firstStep(mac, new Set(["microphone"]))).toBe("accessibility");
    expect(firstStep(mac, new Set(["microphone", "accessibility", "model"]))).toBe("try");
  });
});

describe("a model on the model step", () => {
  const facts = { installed: false, inUse: false, asked: false, pulling: false };

  it("waits its turn, downloads, and is ready once dictation uses it", () => {
    expect(modelState(facts)).toBe("missing");
    expect(modelState({ ...facts, asked: true })).toBe("waiting");
    expect(modelState({ ...facts, asked: true, pulling: true })).toBe("downloading");
    expect(modelState({ ...facts, installed: true })).toBe("here");
    expect(modelState({ ...facts, installed: true, inUse: true })).toBe("ready");
  });

  it("is not ready when chosen but deleted", () => {
    expect(modelState({ ...facts, inUse: true })).toBe("missing");
  });
});
