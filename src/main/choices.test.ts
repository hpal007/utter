/** Tests for Settings' pure helpers (`choices.ts`). */
import { describe, expect, it } from "vitest";
import type { Mic_Serialize as Mic } from "../bindings";
import {
  AGENTS,
  API_KEY,
  CALENDARS,
  SETTING_GROUPS,
  calendarRow,
  choiceLabel,
  advancedLine,
  shownGroups,
  cleanupModelChoices,
  cleanupModelInUse,
  cleanupModels,
  fraction,
  micAway,
  micChoices,
  micInUse,
  micValue,
  startDelayChoices,
  suggestionLine,
  updateLine,
} from "./choices";

const mic = (id: string, name: string, more: Partial<Mic> = {}): Mic => ({
  id,
  name,
  is_default: false,
  built_in: false,
  chosen: false,
  connected: true,
  ...more,
});

describe("Settings' choices", () => {

  it("lists the built-in microphone, the system default, then the others by name", () => {
    const mics = [
      mic("built", "MacBook Pro Microphone", { built_in: true }),
      mic("pods", "AirPods", { is_default: true }),
    ];
    expect(micChoices(mics, "", "system")).toEqual([
      { shown: "Built-in · MacBook Pro Microphone", value: "" },
      { shown: "System default · AirPods", value: "system" },
      { shown: "AirPods", value: "pods" },
    ]);
  });

  it("lists the built-in microphone once while it is the system default", () => {
    const mics = [
      mic("built", "MacBook Pro Microphone", { built_in: true, is_default: true }),
      mic("phone", "iPhone Microphone"),
    ];
    expect(micChoices(mics, "", "system")).toEqual([
      { shown: "Built-in · MacBook Pro Microphone", value: "" },
      { shown: "iPhone Microphone", value: "phone" },
    ]);
    expect(micChoices(mics, "system", "system")).toEqual([
      { shown: "System default · MacBook Pro Microphone", value: "system" },
      { shown: "iPhone Microphone", value: "phone" },
    ]);
  });

  it("keeps a chosen microphone that is not connected, by its id", () => {
    const choices = micChoices([], "usb-1", "system");
    expect(choices.map((choice) => choice.shown)).toEqual([
      "Built-in",
      "System default",
      "usb-1 · not connected",
    ]);
  });

  it("names a chosen microphone that is away, with the one used instead", () => {
    const mics = [
      mic("built", "MacBook Pro Microphone", { built_in: true, is_default: true, chosen: true }),
      mic("pods", "AirPods", { connected: false }),
    ];
    expect(micChoices(mics, "pods", "system")).toEqual([
      { shown: "Built-in · MacBook Pro Microphone", value: "" },
      { shown: "AirPods · not connected, using MacBook Pro Microphone", value: "pods" },
    ]);
    expect(micAway(mics, "pods")?.name).toBe("AirPods");
    expect(micAway(mics, "built")).toBeUndefined();
    expect(micInUse(mics)).toBe("MacBook Pro Microphone");
    // From an app that lists no microphone away: by its id, with the one used.
    expect(micChoices(mics.slice(0, 1), "usb-1", "system").at(-1)?.shown).toBe(
      "usb-1 · not connected, using MacBook Pro Microphone",
    );
  });

  it("reads the built-in microphone named by its id as no choice", () => {
    const mics = [mic("built", "MacBook Pro Microphone", { built_in: true })];
    expect(micValue("built", mics)).toBe("");
    expect(micValue("system", mics)).toBe("system");
    expect(micValue(undefined, mics)).toBe("");
  });

  it("suggests a speech model and says why", () => {
    expect(suggestionLine({ id: "tinyasr-utter", label: "TinyASR-Utter", why: "Utter's own, for Hindi and English together", cleanup: null })).toBe(
      "Suggested: TinyASR-Utter (Utter's own, for Hindi and English together).",
    );
  });

  it("says how far a download has come", () => {
    expect(fraction(237.5, 475)).toBe(0.5);
    expect(fraction(500, 475)).toBe(1);
    expect(fraction(null, 475)).toBe(0);
  });
});

describe("cleanupModelChoices", () => {
  const model = (id: string, chosen = false, installed = true, purpose = "cleanup") => ({
    id,
    label: `Cleanup ${id}`,
    detail: "",
    size_mb: 475,
    installed,
    update: false,
    downloadable: true,
    found_at: null,
    chosen,
    purpose,
  });
  const listed = [
    model("gemma", true),
    model("qwen"),
    model("far", false, false),
    model("nemotron", false, true, "speech"),
  ];

  it("lists the cleanup models on this computer, the one in use by the name the catalog resolves", () => {
    const models = cleanupModels(listed);
    expect(models.map((m) => m.id)).toEqual(["gemma", "qwen"]);
    const now = cleanupModelInUse(models, "utter-dictation-cleanup");
    expect(now).toBe("gemma");
    expect(cleanupModelChoices(models, now).map((c) => c.shown)).toEqual(["Cleanup gemma", "Cleanup qwen"]);
  });

  it("keeps a model not on this computer, or none, at the top, so the list shows what is in use", () => {
    const models = cleanupModels([model("qwen")]);
    expect(cleanupModelChoices(models, "mine.gguf")[0]).toEqual({
      shown: "mine.gguf · not on this computer",
      value: "mine.gguf",
    });
    expect(cleanupModelChoices(models, "")[0]).toEqual({ shown: "None", value: "" });
  });
});

describe("the settings Settings shows", () => {
  const keysOf = (settings: Record<string, unknown>) =>
    shownGroups(new Map(Object.entries(settings))).flatMap((group) => group.rows.map((row) => row.key));

  it("shows the cleanup model while cleanup runs here, the cloud's settings while it runs there", () => {
    const here = keysOf({ cleanup: true, cleanup_engine: "local" });
    expect(here).toContain("cleanup_model");
    expect(here).not.toContain("cloud_model");
    const cloud = keysOf({ cleanup: true, cleanup_engine: "cloud" });
    expect(cloud).toContain("cloud_provider");
    expect(cloud).not.toContain("cleanup_model");
  });

  it("hides cleanup's details while it is off", () => {
    const off = keysOf({ cleanup: false, cleanup_engine: "local" });
    expect(off).toContain("cleanup");
    expect(off).not.toContain("cleanup_engine");
    expect(off).not.toContain("cleanup_model");
  });

  it("shows the address only for a typed one, the context model only while the cursor's text is read", () => {
    const groq = keysOf({ cleanup: true, cleanup_engine: "cloud", cloud_provider: "groq", context_awareness: false });
    expect(groq).not.toContain("cloud_base_url");
    expect(groq).not.toContain("context_model");
    const custom = keysOf({ cleanup: true, cleanup_engine: "cloud", cloud_provider: "custom", context_awareness: true });
    expect(custom).toContain("cloud_base_url");
    expect(custom).toContain("context_model");
    expect(keysOf({ cleanup: true, cleanup_engine: "local", cloud_provider: "custom" })).not.toContain("cloud_base_url");
  });

  it("shows the API key only while cleanup runs in the cloud", () => {
    expect(keysOf({ cleanup: true, cleanup_engine: "cloud" })).toContain(API_KEY);
    expect(keysOf({ cleanup: true, cleanup_engine: "local" })).not.toContain(API_KEY);
  });

  it("keeps the fallback and the guard with cleanup on, wherever it runs", () => {
    expect(keysOf({ cleanup: true, cleanup_engine: "local" })).toEqual(expect.arrayContaining(["cleanup_fallback", "instruction_guard"]));
    expect(keysOf({ cleanup: false })).not.toContain("instruction_guard");
  });

  it("shows the Claude plan's model only for summaries on the plan", () => {
    expect(keysOf({ meeting_summary: "claude-plan" })).toEqual(expect.arrayContaining(["meeting_summary", "claude_plan_model"]));
    const gemma = keysOf({ meeting_summary: "gemma-4-e4b" });
    expect(gemma).toContain("meeting_summary");
    expect(gemma).not.toContain("claude_plan_model");
  });

  it("shows the calendars to sign in to only on a PC", () => {
    // The tests run as a Mac, which reads macOS Calendar.
    expect(keysOf({})).not.toContain(CALENDARS);
    expect(SETTING_GROUPS.find((group) => group.title === "Calendars")?.rows[0].key).toBe(CALENDARS);
  });

  it("says choices in plain words", () => {
    expect(choiceLabel("cleanup_engine", "local")).toBe("This Mac");
    expect(choiceLabel("history_retention", "forever")).toBe("Forever");
    expect(choiceLabel("delete_meeting_audio_after", "never")).toBe("Never");
    expect(choiceLabel("delete_dictation_audio_after", "thirty_days")).toBe("30 days");
    expect(choiceLabel("cloud_provider", "groq")).toBe("groq");
  });
});

describe("the start delay", () => {
  it("offers 0 to 500 ms in steps of 25, keeping one set off them", () => {
    const steps = startDelayChoices(0).map((c) => c.value);
    expect(steps).toHaveLength(21);
    expect(steps.at(-1)).toBe("500");
    expect(startDelayChoices(130).map((c) => c.value)).toContain("130");
  });
});

describe("the Appearance group", () => {
  it("has the Theme row, and the overlay's position ends General's last group", () => {
    const groups = shownGroups(new Map());
    const rows = groups.flatMap((group) => group.rows);
    expect(rows.some((row) => row.key === "appearance" && row.label === "Theme")).toBe(true);
    const general = groups.find((group) => group.title === "Overlay")?.rows.map((row) => row.label) ?? [];
    expect(general.at(-1)).toBe("Overlay position");
    expect(general).not.toContain("Overlay screen");
  });
});

describe("a section's Advanced line", () => {
  const rows = SETTING_GROUPS.flatMap((group) => group.rows).filter((row) => ["start_delay_ms", "cleanup_fallback"].includes(row.key));
  const choices = new Map<string, { default: unknown }>([
    ["start_delay_ms", { default: 0 }],
    ["cleanup_fallback", { default: null }],
  ]);

  it("names what is under it while all is as Utter sets it", () => {
    expect(rows.every((row) => row.advanced)).toBe(true);
    expect(advancedLine(rows, new Map<string, unknown>([["start_delay_ms", 0], ["cleanup_fallback", ""]]), choices)).toBe("Start delay, If cleanup fails");
  });

  it("counts the ones changed instead", () => {
    expect(advancedLine(rows, new Map([["start_delay_ms", 200]]), choices)).toBe("1 changed");
  });
});

describe("the note pop-up key", () => {
  it("sits in Dictation's Keys right after Press to dictate, not in General", () => {
    const groups = shownGroups(new Map());
    const labels = (title: string) => groups.find((group) => group.title === title)?.rows.map((row) => row.label) ?? [];
    const keys = labels("Keys");
    expect(keys[keys.indexOf("Press to dictate") + 1]).toBe("Note pop-up key");
    for (const general of ["Startup", "Storage", "Overlay"]) expect(labels(general)).not.toContain("Note pop-up key");
  });
});

describe("the settings' words", () => {
  it("give a group a purpose only when it says something, and every row a line, but those whose lines are live", () => {
    for (const group of SETTING_GROUPS) {
      expect(group.purpose, group.title).not.toBe("");
      for (const row of group.rows) {
        const live = [AGENTS, API_KEY, CALENDARS].includes(row.key);
        if (!live) expect(row.sub, row.label).toBeTruthy();
      }
    }
  });
});

describe("a calendar account's row", () => {
  it("says where the sign-in stands and offers the one thing to do", () => {
    expect(calendarRow("connected", false, "google")).toEqual({ detail: "Connected.", button: "disconnect", look: false });
    expect(calendarRow("expired", false, "microsoft")).toEqual({ detail: "Sign-in expired: connect again.", button: "connect", look: true });
    expect(calendarRow("not_connected", false, "microsoft").detail).toBe("Not connected. Work, school or personal Microsoft account.");
    expect(calendarRow("not_set_up", false, "google")).toEqual({
      detail: "Not set up in this build of Utter: it has no Google client ID.",
      button: null,
      look: false,
    });
    expect(calendarRow("not_connected", true, "google").button).toBe("cancel");
  });
});

describe("the new version's line", () => {
  it("names both versions, and says nothing while none is newer", () => {
    expect(updateLine({ version: "0.2.8", available: "0.2.9" })).toBe("Utter 0.2.9 is available. You have 0.2.8.");
    expect(updateLine({ version: "0.2.8", available: null })).toBeNull();
    expect(updateLine(null)).toBeNull();
  });
});
