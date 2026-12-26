import { describe, expect, it } from "vitest";
import { headLines, noTranscript } from "./writeup-page";

describe("the lines under a finished call's name", () => {
  const call = {
    started_ms: new Date(2026, 11, 21, 8, 30).getTime(),
    duration_seconds: 2520,
    app_name: "Zoom",
    status: "done",
    writing: null,
    failure: null,
    no_audio: null,
    summary_failure: null,
  } as Parameters<typeof headLines>[0];

  it("say when it was and on what, and nothing more once it is written up", () => {
    expect(headLines(call)).toEqual({ when: "Mon 21 Dec, 08:30–09:12, on Zoom", doing: null, problems: [], aside: null });
    expect(headLines({ ...call, app_name: null, duration_seconds: null }).when).toBe("Mon 21 Dec, 08:30");
  });

  it("say what is still being done, and what went wrong", () => {
    expect(headLines({ ...call, status: "transcribing" }).doing).toBe("Transcribing");
    expect(headLines({ ...call, writing: "Writing the summary…" }).doing).toBe("Writing the summary…");
    expect(headLines({ ...call, status: "failed" })).toMatchObject({ doing: null, problems: ["Not transcribed"] });
    expect(headLines({ ...call, status: "failed", failure: "The recording is silent." }).problems).toEqual(["Not transcribed: The recording is silent."]);
  });
});

describe("a call with no transcript", () => {
  it("says no one spoke only once it is written up", () => {
    expect(noTranscript({ status: "done", writing: null })).toBe("Nothing was said.");
    expect(noTranscript({ status: "transcribing", writing: null })).toContain("once it is written");
    expect(noTranscript({ status: "failed", writing: null })).toBe("This call was not transcribed.");
  });
});
