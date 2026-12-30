/** Tests for the models' pure helpers under AI & Models (`models.ts`). */
import { describe, expect, it } from "vitest";
import type { Model_Serialize as Model } from "../bindings";
import { addedDeleteLine, deleteLine, downloadAction, drafterLeftBehind, fetchedLine, modelGroups, modelLine, modelStatus, modelsOnDisk, sheetWaitsFor, shortHash, size } from "./models";

function model(id: string, purpose: string, more: Partial<Model> = {}): Model {
  return { id, label: id, detail: "Does a thing. 475 MB.", size_mb: 475, installed: true, update: false, downloadable: true, found_at: null, chosen: false, purpose, ...more };
}

const LISTED = [
  model("fast", "speech", { chosen: true }),
  model("english", "speech"),
  model("vad", "speech detection", { size_mb: 2.3 }),
  model("qwen", "cleanup", { chosen: true, size_mb: 1418 }),
  model("gemma", "meeting summary", { installed: false, size_mb: 4650 }),
];

describe("modelGroups", () => {
  it("puts the helpers last and keeps the in-use ones with why", () => {
    const groups = modelGroups(LISTED, new Map([["meeting_model", "english"]]));
    expect(groups.map((group) => group.title)).toEqual(["Speech", "Dictation cleanup", "Meeting summary", "Meeting helpers"]);
    const [fast, english] = groups[0].rows;
    expect(fast.kept).toContain("In use for dictation.");
    // `models.list` marks only dictation's model; the meeting one comes from the settings.
    expect(english.inUse).toBe(true);
    expect(english.kept).toContain("In use for meetings.");
    expect(groups[3].rows[0].kept).toBe("Meetings need it, so it can’t be deleted.");
  });

  it("says nothing keeps a model that is in use but not on this computer", () => {
    const summary = modelGroups([model("gemma", "meeting summary", { installed: false, chosen: true })], new Map())[0].rows[0];
    expect(summary).toMatchObject({ inUse: true, kept: null });
  });

  it("keeps Gemma while it stands in for Claude, and says each model's status", () => {
    const gemma = model("gemma", "meeting summary");
    const row = modelGroups([gemma], new Map([["meeting_summary", "claude-plan"]]))[0].rows[0];
    expect(row.kept).toContain("when Claude can’t be reached");
    expect(modelStatus(row)).toBe("Summaries, as a backup");
    expect(modelStatus(modelGroups([gemma], new Map())[0].rows[0])).toBe("On this Mac");
    expect(modelStatus(modelGroups([{ ...gemma, installed: false }], new Map())[0].rows[0])).toBe("Not downloaded");
  });

  it("names both uses of a speech model dictation and meetings share", () => {
    const row = modelGroups([model("fast", "speech", { chosen: true })], new Map([["meeting_model", "fast"]]))[0].rows[0];
    expect(row.kept).toContain("dictation and meetings");
  });
});

describe("downloadAction", () => {
  it("offers Stop on the row downloading, Download on one not here, nothing once here", () => {
    const missing = model("gemma", "meeting summary", { installed: false });
    expect(downloadAction(missing, "gemma")).toBe("stop");
    expect(downloadAction(missing, "fast")).toBe("download");
    expect(downloadAction(missing, null)).toBe("download");
    expect(downloadAction(model("fast", "speech"), null)).toBeNull();
  });

  it("offers Update on one that works while a newer package is out", () => {
    const older = model("fast", "speech", { chosen: true, update: true });
    expect(downloadAction(older, null)).toBe("update");
    expect(downloadAction(older, "fast")).toBe("stop");
    expect(modelStatus(modelGroups([older], new Map())[0].rows[0])).toBe("Dictation, update ready");
  });
});

describe("modelLine", () => {
  it("drops the size the row shows in its own column", () => {
    expect(modelLine(model("a", "speech"))).toBe("Does a thing.");
    expect(modelLine(model("b", "cleanup", { detail: "Larger. 3.4 GB with its drafter." }))).toBe("Larger.");
  });

  it("starts a helper's with what it does", () => {
    expect(modelLine(model("v", "speaker separation", { detail: "Tells voices apart. 30 MB." }))).toBe("Speaker separation. Tells voices apart.");
  });
});

describe("modelsOnDisk and size", () => {
  it("counts what is in the models folder only", () => {
    const found = model("copy", "cleanup", { found_at: "/elsewhere", size_mb: 1000 });
    expect(modelsOnDisk([...LISTED, found])).toBeCloseTo(475 + 475 + 2.3 + 1418);
    expect([size(2.3), size(475.3), size(4650)]).toEqual(["2.3 MB", "475 MB", "4.7 GB"]);
  });
});

describe("deleteLine", () => {
  it("says a published model can come back, and an added one cannot", () => {
    expect(deleteLine(model("a", "speech"))).toContain("You can download it again.");
    expect(addedDeleteLine(model("b", "cleanup", { downloadable: false, size_mb: 1418 }))).toContain("Delete its 1.4 GB file too");
  });
});

describe("fetchedLine", () => {
  it("says when the list was fetched, or that it was not", () => {
    expect(fetchedLine(null)).toBe("Model list not checked yet");
    expect(fetchedLine(new Date(2026, 10, 30, 9, 4).getTime())).toBe("Model list checked 30 Nov 2026, 09:04");
  });
});

describe("the Add sheet", () => {
  const ready = { name: "Mine", runtime: "qwen", prompt: "utter-v4", fileRead: true, drafter: null };
  it("waits for the file, a name, a runtime, a prompt and a Gemma model's drafter", () => {
    expect(sheetWaitsFor(ready)).toBeNull();
    expect(sheetWaitsFor({ ...ready, fileRead: false })).toBe("Reading the file…");
    expect(sheetWaitsFor({ ...ready, name: "  " })).toBe("Give the model a name.");
    expect(sheetWaitsFor({ ...ready, prompt: "" })).toBe("Pick the prompt it was trained on.");
    expect(sheetWaitsFor({ ...ready, runtime: "gemma" })).toBe("A Gemma model needs its drafter.");
    expect(sheetWaitsFor({ ...ready, runtime: "gemma", drafter: { reading: true } })).toBe("Reading the file…");
    expect(sheetWaitsFor({ ...ready, runtime: "gemma", drafter: { reading: false } })).toBeNull();
    expect(shortHash("3f2a" + "0".repeat(56) + "c91e")).toBe("3f2a…c91e");
  });
});

describe("the Edit sheet's old drafter", () => {
  const edited = { drafter: "old-d.gguf", drafter_shared: false };
  it("is asked about when Save takes it off or swaps it", () => {
    expect(drafterLeftBehind(edited, null)).toBe("old-d.gguf");
    expect(drafterLeftBehind(edited, "/Users/me/new-d.gguf")).toBe("old-d.gguf");
  });
  it("is not asked about when kept, shared or never there", () => {
    expect(drafterLeftBehind(edited, "old-d.gguf")).toBeNull();
    expect(drafterLeftBehind(edited, "/Users/me/old-d.gguf")).toBeNull();
    expect(drafterLeftBehind({ ...edited, drafter_shared: true }, null)).toBeNull();
    expect(drafterLeftBehind({ drafter: null, drafter_shared: false }, "/Users/me/new-d.gguf")).toBeNull();
  });
});
