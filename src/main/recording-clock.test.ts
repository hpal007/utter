import { describe, expect, it } from "vitest";
import { RecordingClock } from "./recording-clock";

describe("RecordingClock", () => {
  it("runs on from what the app said, and stops with the recording", () => {
    const clock = new RecordingClock();
    expect(clock.badge(1_000)).toBeNull();
    clock.told(0, 1_000);
    expect(clock.badge(66_000)).toBe("● 01:05");
    clock.told(null, 70_000);
    expect(clock.badge(71_000)).toBeNull();
  });

  it("starts part way for a window opened during a recording", () => {
    const clock = new RecordingClock();
    clock.told(90, 5_000);
    expect(clock.badge(15_000)).toBe("● 01:40");
  });
});
