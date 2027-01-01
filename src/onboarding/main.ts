/**
 * Onboarding: the small window a first run opens (`main_window::open_if_needed`), one step per
 * screen: Welcome, the microphone, Accessibility (Mac only), the two models, Try it, meetings
 * (Mac only, can be skipped) and Done. Back, the step dots and the step's button sit along the
 * bottom. It asks Utter as Settings does (`doctor` for the permissions, `models.suggest`,
 * `models.pull`, `config.set`), so the two never disagree. A download goes on, and its model is
 * put in use, by the app itself (`models.pull` with `onboarding`), so closing the window or Done
 * does not end it. A step already done is passed over on
 * the way forward; closing the window part way leaves it to open again at the next launch, and
 * Done keeps it finished (`onboarding_done`).
 */
import "../overlay/tokens.css";
import "../overlay/motion.css";
import "../overlay/button.css";
import "./Onboarding.css";
import {
  commands,
  type Check_Serialize as Check,
  type ConfigSet_Serialize as ConfigSet,
  type Model_Serialize as Model,
  type ModelsCatalog_Serialize as ModelsCatalog,
  type ModelSuggestion,
  type PullProgress,
} from "../bindings";
import { ask } from "../main/ask";
import { el, fill, type Child } from "../main/el";
import { keyLabel } from "../main/key-label";
import { takeDictation } from "../main/typed";
import { followTheme } from "../overlay/look";
import { firstStep, modelState, nextStep, stepsFor, type Step } from "./steps";
// The menu bar's own picture of Utter (a template image: black, coloured by the menu bar).
import trayIcon from "../../src-tauri/icons/tray.png";

const root = document.getElementById("root");
if (!root) throw new Error("onboarding.html has no #root");

/** Windows, where there is no Accessibility to allow and no call prompt. */
const WINDOWS = navigator.userAgent.includes("Windows");
const STEPS = stepsFor(WINDOWS);

/** How often the permissions are read again while a step waits on one. */
const POLL_MS = 1000;

/** What Utter says now. */
interface Known {
  checks: Check[];
  settings: Map<string, unknown>;
  suggestion: ModelSuggestion | null;
  models: Model[];
}

let known: Known | null = null;
let step: Step = "welcome";
/** The model step's two models. */
type Role = "speech" | "cleanup";
/** The downloads asked for, the one running first: Utter runs one at a time. */
let asked: Role[] = [];
/** The running one's progress so far; it goes on while the steps move. */
let pulling: { role: Role; done: number; total: number } | null = null;
/** Why a model did not download, until it is tried again. */
const failed = new Map<Role, string>();
/** The published cleanup models' list is being fetched, or why it was not. */
let list: "reading" | { error: string } | null = null;
/** What went wrong last, said on the step that asked. */
let problem: string | null = null;
/** What is in the Try it box, kept through a redraw. */
let tried = "";

const check = (name: string) => known?.checks.find((one) => one.name === name);
const ok = (name: string) => check(name)?.ok === true;
const text = (value: unknown) =>
  typeof value === "string" ? value : value == null ? "" : String(value);

/** The key to hold, as the Mac shows it ("Right ⌥"); the default when none is read. */
function holdKey(): string {
  const key = text(known?.settings.get("shortcuts.hold"));
  return key && key !== "off"
    ? keyLabel(key)
    : keyLabel(WINDOWS ? "Right Alt" : "Right Option");
}

/** The speech model in use when it is on this computer. */
function readyModel(): Model | undefined {
  const id = text(known?.settings.get("model"));
  return known?.models.find((model) => model.id === id && model.installed);
}

/** The model offered for `role`, as `models.suggest` says; no cleanup model until the published
 * list was fetched once. */
function offered(role: Role): Model | undefined {
  const id = role === "speech" ? known?.suggestion?.id : known?.suggestion?.cleanup;
  return known?.models.find((model) => model.id === id);
}

/** Whether dictation uses `role`'s model already: any speech model that is here, or cleanup on
 * with one chosen, here or in the cloud. */
function inUse(role: Role): boolean {
  if (role === "speech") return readyModel() !== undefined;
  if (known?.settings.get("cleanup") !== true) return false;
  if (text(known.settings.get("cleanup_engine")) === "cloud") return true;
  return known.models.some((model) => model.purpose === "cleanup" && model.chosen && model.installed);
}

const stateOf = (role: Role) =>
  modelState({
    installed: inUse(role) || offered(role)?.installed === true,
    inUse: inUse(role),
    asked: asked.includes(role),
    pulling: pulling?.role === role,
  });

/** Which steps are done now, for passing over them. */
function doneNow(): Set<Step> {
  const done = new Set<Step>();
  if (ok("microphone access")) done.add("microphone");
  if (ok("accessibility")) done.add("accessibility");
  if (readyModel()) done.add("model");
  return done;
}

/** Reads what Utter says now and redraws. `poll` redraws only when something changed, so the Try
 * it box is not replaced under what is being typed. */
async function refresh(poll = false) {
  const before = JSON.stringify(known, spelled);
  const [checks, settings, suggestion, models] = await Promise.all([
    ask<Check[]>({ cmd: "doctor", args: { open: false } }),
    ask<ConfigSet[]>({ cmd: "config.get" }),
    ask<ModelSuggestion>({ cmd: "models.suggest" }),
    ask<Model[]>({ cmd: "models.list" }),
  ]);
  known = {
    checks: checks.ok ? checks.data : (known?.checks ?? []),
    settings: settings.ok
      ? new Map(settings.data.map((setting) => [setting.key, setting.value]))
      : (known?.settings ?? new Map()),
    suggestion: suggestion.ok ? suggestion.data : (known?.suggestion ?? null),
    models: models.ok ? models.data : (known?.models ?? []),
  };
  if (!poll || JSON.stringify(known, spelled) !== before) draw();
}

/** For `JSON.stringify`: a map as its entries, which it would leave out. */
const spelled = (_: string, value: unknown) => (value instanceof Map ? [...value] : value);

/** Asks for one permission, or opens its page in System Settings once it was refused, as
 * Settings' Allow does; the doctor's words say what is left to do. */
async function allow(name: string) {
  problem = null;
  const answer = await ask<Check[]>({
    cmd: "doctor",
    args: { open: true, only: name },
  });
  if (!answer.ok) problem = answer.error;
  await refresh();
}

/** Asks for `role`'s model: downloaded now, or once the one running is done. */
function download(role: Role) {
  failed.delete(role);
  if (asked.includes(role)) return;
  asked.push(role);
  if (asked.length === 1) void pullAsked();
  else draw();
}

/** Downloads what was asked for, one after the other, each put in use by the app once it is in. */
async function pullAsked() {
  for (let role = asked[0]; role; role = asked[0]) {
    const model = offered(role);
    if (model) await pull(role, model);
    asked = asked.slice(1);
    await refresh();
  }
}

async function pull(role: Role, model: Model) {
  pulling = { role, done: 0, total: model.size_mb };
  draw();
  const answer = await ask<Model | null, PullProgress>(
    { cmd: "models.pull", args: { id: model.id, onboarding: true } },
    (progress) => {
      pulling = { role, done: progress.done_mb, total: progress.total_mb };
      drawProgress();
    },
  );
  pulling = null;
  if (!answer.ok) failed.set(role, answer.error);
}

/** Fetches the published cleanup models' list, which a first run may not have yet. */
async function readList() {
  if (list === "reading") return;
  list = "reading";
  draw();
  const answer = await ask<ModelsCatalog>({ cmd: "models.reload" });
  list = answer.ok ? null : { error: answer.error };
  await refresh();
}

async function setCalls(on: boolean) {
  const answer = await ask<ConfigSet>({
    cmd: "config.set",
    args: { key: "ask_to_record_calls", value: on ? "on" : "off" },
  });
  problem = answer.ok ? null : answer.error;
  await refresh();
}

function go(to: Step) {
  step = to;
  problem = null;
  draw();
  if (to === "model" && !offered("cleanup")) void readList();
  if (to === "try")
    document.querySelector<HTMLTextAreaElement>(".try-box")?.focus();
}

const forward = () => go(nextStep(STEPS, step, doneNow()));
const back = () => go(STEPS[Math.max(0, STEPS.indexOf(step) - 1)]);

// ---- drawing ----

/** A button that runs `run` when clicked; without one it is drawn disabled. */
function button(words: string, run: (() => void) | null, kind = "main") {
  const element = el(
    "button",
    { class: `btn ${kind}`, type: "button", disabled: !run },
    words,
  );
  return run ? withClick(element, run) : element;
}

function withClick<T extends HTMLElement>(element: T, run: () => void): T {
  element.addEventListener("click", run);
  return element;
}

const done = (words: string) => el("span", { class: "ob-ok" }, words);
const waiting = (words: string) => el("span", { class: "ob-waiting" }, words);
const small = (words: string) => el("span", { class: "ob-small" }, words);
const keycap = (words: string) => el("span", { class: "ob-key" }, words);

/** "512 MB" or "1.1 GB". */
function size(mb: number): string {
  return mb >= 1000 ? `${(mb / 1000).toFixed(1)} GB` : `${Math.round(mb)} MB`;
}

/** The running download as a bar. */
function bar(): HTMLElement {
  const share = pulling && pulling.total > 0 ? Math.min(1, pulling.done / pulling.total) : 0;
  return el(
    "div",
    { class: "ob-progress" },
    el("b", { style: `width:${(share * 100).toFixed(1)}%` }),
  );
}

/** Moves the bar and its size on, leaving the buttons as they are: a tick comes four times a
 * second, and one replaced between a press and its release would not be clicked. */
function drawProgress() {
  const shown = root?.querySelector(".ob-progress");
  if (!shown) return;
  const line = shown.closest(".ob-row")?.querySelector(".ob-small");
  if (line) line.textContent = sofar();
  shown.replaceWith(bar());
}

/** "32 MB of 71 MB". */
const sofar = () =>
  pulling ? `${size(pulling.done)} of ${size(pulling.total)}` : "";

/** What a step shows: its kicker, its heading's two tones, why, the middle, and its button. */
interface Screen {
  big: [string, string];
  why?: Child[];
  middle?: Child;
  action: HTMLElement;
}

function screen(): Screen {
  const key = holdKey();
  switch (step) {
    case "welcome":
      return {
        big: ["Speak,", " and it’s typed."],
        why: [
          "Hold a key and talk; your words appear where your cursor is. Utter also records your meetings and writes them up. It all runs on this ",
          WINDOWS ? "PC." : "Mac.",
        ],
        action: button("Get started", forward),
      };
    case "microphone":
      return {
        big: ["Let Utter", " hear you."],
        why: [
          "Utter listens only while you hold the key or a meeting records.",
        ],
        middle: ok("microphone access")
          ? done("Microphone allowed")
          : small(
              problem ??
                sentence(
                  check("microphone access")?.detail,
                  "macOS will ask once.",
                ),
            ),
        action: ok("microphone access")
          ? button("Continue", forward)
          : button("Allow microphone", () => void allow("microphone access")),
      };
    case "accessibility":
      return {
        big: ["Let Utter", " type for you."],
        why: [
          "Accessibility lets Utter notice the key you hold and put the words where your cursor is.",
        ],
        middle: ok("accessibility")
          ? done("Accessibility on")
          : // macOS 27 calls the page System & App Protection Override, and its prompt does not
            // always put Utter in the list, so + is said too.
            waiting(
              "Turn on Utter in the list System Settings opens. Not there? Click + under the list and pick Utter. This ticks itself.",
            ),
        action: ok("accessibility")
          ? button("Continue", forward)
          : button("Open System Settings", () => void allow("accessibility")),
      };
    case "model":
      return modelScreen();
    case "try":
      return tryScreen(key);
    case "meetings":
      return meetingsScreen();
    case "done":
      return {
        big: ["You’re", " ready."],
        why: [
          WINDOWS
            ? "Utter lives in the tray. Hold "
            : "Utter lives in the menu bar. Hold ",
          keycap(key),
          " anywhere to dictate.",
          asked.includes("cleanup")
            ? " Cleanup turns on once it has downloaded."
            : failed.has("cleanup")
              ? " Cleanup did not download; try again in Settings."
              : null,
        ],
        middle: WINDOWS
          ? null
          : el(
              "div",
              { class: "ob-menubar" },
              el(
                "span",
                { class: "ob-icon" },
                el("img", { src: trayIcon, alt: "Utter’s icon" }),
              ),
              el("span", {}, clock()),
            ),
        action: button("Done", () => void commands.onboardingDone()),
      };
  }
}

/** One model on the model step: what it does, its size or progress, and its button. */
function modelRow(role: Role): HTMLElement {
  const model = offered(role);
  const state = stateOf(role);
  const name = role === "speech" ? "Speech" : "Cleanup";
  const does =
    role === "speech"
      ? "Hindi and English"
      : "Tidies your words, optional";
  let line = model ? `${does} · ${size(model.size_mb)}` : does;
  let side: Child;
  switch (state) {
    case "ready":
      side = done("Ready");
      break;
    case "downloading":
      line = sofar();
      side = bar();
      break;
    case "waiting":
      side = small("Waiting");
      break;
    default: {
      // Speech goes first: cleanup is the larger, and nothing can be dictated without speech.
      const first = role === "speech" || stateOf("speech") === "ready" || asked.includes("speech");
      const words = failed.has(role) ? "Try again" : state === "here" ? "Use" : "Download";
      side = button(words, model && first ? () => download(role) : null);
      if (!model && role === "cleanup") {
        line = list && list !== "reading" ? "The models’ list was not fetched" : "Reading the models’ list…";
        if (list && list !== "reading") side = button("Try again", () => void readList());
      }
    }
  }
  return el(
    "div",
    { class: "ob-row" },
    el("span", { class: "ob-grow" }, el("b", {}, name), small(line)),
    el("span", { class: "ob-side" }, side),
  );
}

function modelScreen(): Screen {
  const other = withClick(
    el("button", { class: "ob-link", type: "button" }, "Other models"),
    () => {
      void ask({ cmd: "window.open", args: { page: "setup" } });
    },
  );
  const why = failed.get("speech") ?? failed.get("cleanup") ?? problem;
  return {
    big: ["Two models,", WINDOWS ? " on this PC." : " on this Mac."],
    why: ["Downloads keep going while you carry on."],
    middle: el(
      "div",
      {},
      el("div", { class: "ob-panel ob-rows" }, modelRow("speech"), modelRow("cleanup")),
      why ? el("div", { class: "ob-problem ob-line", title: why }, why) : null,
      el("div", { class: "ob-under" }, other),
    ),
    action: button("Continue", readyModel() || asked.includes("speech") ? forward : null),
  };
}

function tryScreen(key: string): Screen {
  const why = ["Hold ", keycap(key), ", say something, then let go."];
  if (!readyModel()) {
    const middle = asked.includes("speech")
      ? el(
          "div",
          { class: "ob-panel ob-quiet" },
          "Ready when the model is.",
          bar(),
          el("div", { class: "ob-small ob-under" }, sofar()),
        )
      : el(
          "div",
          { class: "ob-panel ob-quiet" },
          failed.get("speech") ?? "The speech model is not downloaded yet.",
        );
    const action = asked.includes("speech")
      ? button("Continue", null)
      : button("Back to the model", () => go("model"));
    return { big: ["Try it.", ""], why, middle, action };
  }
  const shortcuts = check("shortcuts");
  const box = el("textarea", {
    class: "try-box",
    placeholder: "Your words land here.",
    rows: "3",
  });
  box.value = tried;
  box.addEventListener("input", () => {
    tried = box.value;
  });
  return {
    big: ["Try it.", ""],
    why,
    middle: el(
      "div",
      {},
      box,
      shortcuts && !shortcuts.ok
        ? el("div", { class: "ob-problem" }, sentence(shortcuts.detail, ""))
        : null,
    ),
    action: button("Continue", forward),
  };
}

function meetingsScreen(): Screen {
  const raw = known?.settings.get("ask_to_record_calls");
  const calls = raw !== false && raw !== "off" && raw !== "false";
  const toggle = withClick(
    el("button", {
      class: `ob-switch ${calls ? "on" : ""}`,
      type: "button",
      role: "switch",
      "aria-checked": calls ? "true" : "false",
      "aria-label": "Ask to record calls",
    }),
    () => void setCalls(!calls),
  );
  const calendar = ok("calendars")
    ? done("Allowed")
    : button("Allow", () => void allow("calendars"), "");
  const skip = withClick(
    el("button", { class: "ob-link", type: "button" }, "Skip"),
    forward,
  );
  return {
    big: ["Meetings", " too."],
    why: [
      "Utter can record your calls and write them up. You can set this later.",
    ],
    middle: el(
      "div",
      {},
      el(
        "div",
        { class: "ob-panel ob-rows" },
        el(
          "div",
          { class: "ob-row" },
          el(
            "span",
            { class: "ob-grow" },
            el("b", {}, "Calendar"),
            small("Shows your next meeting in the menu bar"),
          ),
          calendar,
        ),
        el(
          "div",
          { class: "ob-row" },
          el(
            "span",
            { class: "ob-grow" },
            el("b", {}, "Ask to record calls"),
            small("A banner asks when a call starts"),
          ),
          toggle,
        ),
      ),
      problem ? el("div", { class: "ob-problem" }, problem) : null,
    ),
    action: el("span", { class: "ob-pair" }, skip, button("Continue", forward)),
  };
}

/** The doctor's words as a sentence, or `fallback` without them. */
function sentence(words: string | undefined, fallback: string): string {
  if (!words) return fallback;
  const said = words.charAt(0).toUpperCase() + words.slice(1);
  return /[.!?]$/.test(said) ? said : `${said}.`;
}

/** "Mon 22 Dec 17:48", the menu bar's clock as drawn on Done. */
function clock(): string {
  const now = new Date();
  const day = now
    .toLocaleDateString("en-GB", {
      weekday: "short",
      day: "numeric",
      month: "short",
    })
    .replace(",", "");
  const time = now.toLocaleTimeString("en-GB", {
    hour: "2-digit",
    minute: "2-digit",
  });
  return `${day} ${time}`;
}

function draw() {
  if (!root) return;
  const shown = screen();
  const at = STEPS.indexOf(step);
  const counted = STEPS.length - 2;
  const kicker =
    step === "welcome"
      ? "Utter"
      : step === "done"
        ? "All set"
        : `Step ${at} of ${counted}`;
  const dots = el("span", {
    class: "ob-dots",
    "aria-label": `Step ${at + 1} of ${STEPS.length}`,
  });
  STEPS.forEach((_, index) =>
    dots.append(
      el("i", { class: index === at ? "on" : index < at ? "past" : "" }),
    ),
  );
  const showBack = at > 0 && step !== "done";
  const typed = document.activeElement;
  const cursor =
    typed instanceof HTMLTextAreaElement ? ([typed.selectionStart, typed.selectionEnd] as const) : null;
  fill(
    root,
    el(
      "div",
      { class: "ob" },
      el("div", { class: "ob-drag", "data-tauri-drag-region": true }),
      el(
        "main",
        { class: "ob-body" },
        el("div", { class: "ob-kick" }, kicker),
        el(
          "h1",
          { class: "ob-big" },
          shown.big[0],
          shown.big[1] ? el("span", {}, shown.big[1]) : null,
        ),
        shown.why ? el("p", { class: "ob-why" }, ...shown.why) : null,
        el("div", { class: "ob-fill" }, shown.middle),
      ),
      el(
        "footer",
        { class: "ob-bar" },
        showBack
          ? withClick(
              el("button", { class: "ob-back", type: "button" }, "Back"),
              back,
            )
          : el("span", { class: "ob-back" }),
        dots,
        shown.action,
      ),
    ),
  );
  // The try box keeps the keyboard and the cursor through a redraw, so the next dictation lands in
  // it too.
  const box = document.querySelector<HTMLTextAreaElement>(".try-box");
  if (box && cursor) {
    box.focus();
    box.setSelectionRange(...cursor);
  }
}

takeDictation();
followTheme();
// The permissions given in System Settings, and a model finished, show without a click.
setInterval(() => {
  if (
    step === "microphone" ||
    step === "accessibility" ||
    step === "meetings" ||
    step === "try"
  )
    void refresh(true);
}, POLL_MS);
window.addEventListener("focus", () => void refresh(true));
void refresh().then(() => go(firstStep(STEPS, doneNow())));
