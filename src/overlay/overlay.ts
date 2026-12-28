/**
 * The overlay webview's panel: draws each overlay state Rust sends and reports the panel's size
 * back so Rust can test the pointer against it.
 */
import {
  commands,
  type OverlayState_Serialize as OverlayState,
} from "../bindings";
import { keyLabel } from "../main/key-label";
import * as capsule from "./capsule";
import { Motion, STILL, type Moves } from "./motion";
import { Voice } from "./voice";

type VisibleState = Exclude<OverlayState, { phase: "hidden" }>;

/** The capsule's fade-out (`Overlay.css`), with a frame to spare. */
const FADE_OUT_MS = 500;

/** Words leave quickly, and the next come in once they are gone. */
const LEAVE_MS = 130;
const COME_MS = 260;
const COME_AFTER_MS = 110;

/**
 * The overlay as one small black pill, the same in light and dark. At rest it is a flat
 * line of tiny U's; a voice lifts them into a wave while a dictation or a meeting records, and they
 * draw in and fade
 * for a question's or a notice's words (`motion.ts`). The words come and go over them. It moves
 * inside a fixed window, is never focused, and takes clicks only where Rust lets it (tauri.md,
 * "The recording overlay"). Rust tests the pointer against the size this reports. Plain DOM, no
 * framework.
 */
export class Overlay {
  private readonly root: HTMLElement;
  /** The capsule while something is shown or fading; `null` once taken down. */
  private card: HTMLDivElement | null = null;
  private row: HTMLDivElement | null = null;
  private drawn: DrawnRow | null = null;
  private motion: Motion | null = null;
  private shown: VisibleState | null = null;
  private appeared = false;
  private entering = false;
  private enterFrames: number[] = [];
  /** How tall a notice's words come to, in points; 0 until measured. */
  private textHeight = 0;
  /** The voices heard: a dictation's or your side of a meeting, and the call. */
  private readonly you = new Voice();
  private readonly them = new Voice();
  /** The timer that removes the capsule once its fade-out ends. */
  private takeDownTimer = 0;
  /** The size last sent to Rust, so each is sent once while visible. */
  private reported = "";

  constructor(root: HTMLElement) {
    this.root = root;
  }

  /** What Rust says to show. */
  state(next: OverlayState) {
    window.clearTimeout(this.takeDownTimer);
    if (next.phase === "hidden") {
      // Kept on screen while it fades out, then taken down so its frame loops stop.
      this.appeared = false;
      this.update();
      this.takeDownTimer = window.setTimeout(
        () => this.takeDown(),
        FADE_OUT_MS,
      );
      return;
    }
    const before = { shown: this.shown, appeared: this.appeared };
    this.hear(next, before.shown);
    if (!before.appeared) this.enter();
    this.shown = next;
    this.appeared = true;
    // Levels come 30 times a second; only a new phase or clock redraws.
    if (!before.appeared || !sameView(before.shown, next)) {
      // A notice's words are measured afresh; the same view again keeps its measure.
      this.textHeight = 0;
      this.draw(next);
      this.render(true);
    } else {
      this.motion?.wake();
    }
  }

  /** Takes the levels `next` brings, afresh when another kind of recording starts. */
  private hear(next: VisibleState, before: VisibleState | null) {
    if (next.phase !== before?.phase) {
      this.you.forget();
      this.them.forget();
    }
    const now = performance.now();
    if (next.phase === "listening") this.you.take(next.level ?? 0, now);
    if (next.phase === "meeting") {
      this.you.take(next.you ?? 0, now);
      this.them.take(next.them ?? 0, now);
    }
  }

  /** Redraws the status line for what changed besides the state, and lays the panel out. */
  private redrawRow() {
    if (this.shown) {
      this.drawRow(this.shown);
      this.render(false);
    }
  }

  /** The look changed: a move between the screen's halves redraws the panel against the edge it
   * now grows from. */
  placed() {
    this.redrawRow();
  }

  /** Two frames at the new size and the pop-in's start, then the pop-in. */
  private enter() {
    this.enterFrames.forEach(cancelAnimationFrame);
    this.entering = true;
    const first = requestAnimationFrame(() => {
      const second = requestAnimationFrame(() => {
        this.entering = false;
        this.update();
      });
      this.enterFrames = [second];
    });
    this.enterFrames = [first];
  }

  private takeDown() {
    this.motion?.stop();
    this.motion = null;
    this.drawn = null;
    this.card?.remove();
    this.card = this.row = null;
    this.shown = null;
    this.reported = "";
  }

  /** What a click at `target` does: the action of the button under it, if any. */
  private actionAt(target: EventTarget | null): (() => void) | null {
    const button =
      target instanceof Element
        ? target.closest<HTMLElement>("[data-action]")
        : null;
    switch (button?.dataset.action) {
      case "call-record":
        return () => void commands.overlayCallRecord();
      case "call-decline":
        return () => void commands.overlayCallDecline();
    }
    if (this.shown?.phase === "meetingRefused") {
      const { fix } = this.shown;
      if (button?.dataset.action === "refusal-close") return () => void commands.overlayRefusalClose();
      if (button?.dataset.action === "refusal-fix") return () => void commands.overlayRefusalFix(fix);
      return null;
    }
    switch (button?.dataset.action) {
      case "dictation-finish":
        return () => void commands.overlayDictationFinish();
      case "dictation-discard":
        return () => void commands.overlayDictationDiscard();
    }
    // A click on a notice opens the fix it names, or else puts it away.
    if (this.shown?.phase === "notice")
      return () => void commands.overlayNoticeClick();
    // A click on the meeting's pill opens the live transcript.
    if (this.shown?.phase === "meeting")
      return () => void commands.overlayMeetingOpen();
    const asked = this.shown?.phase === "keepMeeting" ? this.shown.id : null;
    if (asked === null) return null;
    switch (button?.dataset.action) {
      case "meeting-keep":
        return () => void commands.overlayMeetingKeep(asked);
      case "meeting-discard":
        return () => void commands.overlayMeetingDiscard(asked);
    }
    return null;
  }

  /** The capsule's insides for `shown`: the status line. */
  private draw(shown: VisibleState) {
    if (!this.card) {
      this.card = element("div", "capsule");
      // A press drags the overlay; one that does not move is a click.
      this.card.addEventListener("pointerdown", (event) => {
        if (event.button !== 0) return;
        const action = this.actionAt(event.target);
        void commands.overlayDrag().then((result) => {
          if (result.status === "ok" && !result.data) action?.();
        });
      });
      this.motion = new Motion(this.card, () => ({ you: this.you.level, them: this.them.level }));
      this.root.append(this.card);
    }
    if (!this.row) {
      this.row = element("div", "row");
      this.row.setAttribute("role", "status");
      this.row.setAttribute("aria-live", "polite");
      this.card.replaceChildren(...(this.motion ? [this.motion.canvas] : []), this.row);
    }
    this.drawRow(shown);
  }

  /** The words over the U's; a recording's stay and change in place, any others leave as the next
   * come in. */
  private drawRow(shown: VisibleState) {
    if (!this.row) return;
    // Standing up or lying down draws them afresh too.
    const key =
      shown.phase === "listening"
        ? `listening ${shown.hands_free} ${stands(shown)}`
        : shown.phase === "meeting"
          ? `meeting ${stands(shown)}`
          : `${JSON.stringify(shown)} ${stands(shown)}`;
    if (this.drawn?.key === key) {
      this.drawn.refresh?.(shown);
      return;
    }
    const leaving = this.drawn?.node;
    this.drawn = rowFor(shown, key);
    this.row.append(this.drawn.node);
    if (!leaving) return;
    if (STILL || this.entering) {
      leaving.remove();
      return;
    }
    leaving.classList.add("leaving");
    leaving.setAttribute("aria-hidden", "true");
    leaving.animate({ opacity: 0 }, { duration: LEAVE_MS, easing: "ease-out", fill: "forwards" }).onfinish =
      () => leaving.remove();
    this.drawn.node.animate(
      [{ opacity: 0, filter: "blur(2px)" }, { opacity: 1, filter: "blur(0)" }],
      { duration: COME_MS, delay: COME_AFTER_MS, easing: "ease-out", fill: "backwards" },
    );
  }

  /** Lays the capsule out, then measures the lines it holds and lays it out again if they changed. */
  private render(measure: boolean) {
    this.update();
    if (measure && this.measure()) this.update();
  }

  /** How tall a notice's words come to, at their own width; true when that changed. */
  private measure(): boolean {
    let height = this.textHeight;
    if (this.shown?.phase === "notice" || this.shown?.phase === "meetingRefused") {
      // The one coming in: words on their way out are in the row still.
      const text = this.drawn?.node.querySelector<HTMLElement>(".notice-text");
      if (text) {
        height = text.scrollHeight;
        text.classList.toggle("overflowing", height > capsule.NOTICE_TEXT_MAX);
      }
    }
    const changed = height !== this.textHeight;
    this.textHeight = height;
    return changed;
  }

  /** Sets the capsule's size and classes, and reports its size for the pointer test. */
  private update() {
    const card = this.card;
    if (!card) return;
    const drawn = drawnOf(this.shown, this.textHeight);
    const { size } = drawn;
    const standing = this.shown !== null && stands(this.shown);
    const visible = this.appeared && !this.entering;
    card.className = [
      "capsule",
      standing && "standing",
      visible && "appeared",
      this.entering && "entering",
    ]
      .filter(Boolean)
      .join(" ");
    // Fading out, it keeps its shape.
    if (this.appeared) this.motion?.to(drawn, movesOf(this.shown), standing, this.entering);
    if (!visible) {
      this.reported = "";
      return;
    }
    // The edge it grows from is in it so a move between the screen's halves re-sends the size.
    const edge = document.documentElement.dataset.down ?? "";
    const reported = `${size.width} ${size.height} ${size.radius} ${edge}`;
    if (reported === this.reported) return;
    this.reported = reported;
    void commands.overlayCapsule(size.width, size.height, size.radius, capsule.MARGIN);
  }
}

/** Whether `a` and `b` draw the same, levels aside. */
function sameView(a: VisibleState | null, b: VisibleState): boolean {
  if (a === null || a.phase !== b.phase) return false;
  if (a.phase === "listening" && b.phase === "listening") {
    return (
      a.clock === b.clock &&
      a.hands_free === b.hands_free
    );
  }
  if (a.phase === "meeting" && b.phase === "meeting") return a.clock === b.clock;
  return JSON.stringify(a) === JSON.stringify(b);
}

/** The panel's size and U's for `shown`; a notice's words came to `measured` tall. */
function drawnOf(shown: VisibleState | null, measured: number): capsule.Drawn {
  switch (shown?.phase) {
    case "listening":
      return capsule.listening(shown.hands_free, stands(shown));
    case "transcribing":
      return capsule.transcribing(shown.note ? lineText(shown.note) : null, stands(shown));
    case "notice":
      return capsule.notice(noticeWidth(shown), measured);
    case "meetingRefused":
      return capsule.refusal(refusalWidth(shown), measured, fixWidth(shown));
    case "callOffer":
      return capsule.question(lineText(OFFER_WORDS));
    case "keepMeeting":
      return capsule.question(lineText(`${shown.headline} `, shown.clock));
    case "meeting":
      return capsule.meeting(
        clockWidth(shown.clock),
        stands(shown),
      );
    default: {
      const words = shown && hintWords(shown);
      return words ? capsule.hint(lineText(words)) : capsule.resting(shown !== null && stands(shown));
    }
  }
}

/** What moves the U's in `shown`. */
function movesOf(shown: VisibleState | null): Moves {
  if (shown?.phase === "transcribing") return "writing";
  if (shown?.phase === "meeting") return "voices";
  return shown?.phase === "listening" ? "voice" : "still";
}

/** How wide a line's words are in its 13 pt type: the words in medium, as the pill draws them,
 * then any grey figure after them (a clock, a length) in regular. */
function lineText(words: string, figure = ""): number {
  // The figure is drawn with digits all as wide as 0, so it never moves as it counts.
  return textWidth(words, 500, 13) + textWidth(figure.replace(/\d/g, "0"), 400, 13);
}

/** The words drawn for a state, and how a recording's change in place. */
type DrawnRow = {
  key: string;
  node: HTMLElement;
  refresh?: (shown: VisibleState) => void;
};

/** The words for `shown`: what the panel says over its U's. */
function rowFor(shown: VisibleState, key: string): DrawnRow {
  switch (shown.phase) {
    case "resting":
      return restingRow(key, shown);
    case "listening":
      return recordingRow(key, shown);
    case "transcribing":
      return writingRow(key, stands(shown) ? null : shown.note);
    case "callOffer":
      return offerRow(key, shown.name);
    case "keepMeeting":
      return keepRow(key, shown);
    case "notice":
      return noticeRow(key, shown);
    case "meetingRefused":
      return refusalRow(key, shown);
    case "meeting":
      return meetingRow(key, shown, stands(shown));
  }
}

/** Whether `shown` stands up: the pill at rest, a dictation's or a meeting's, while the overlay sits on a side
 * or in the middle of the screen (Rust's look, `data-stand` on `<html>`). Everything else lies
 * flat wherever it is. */
function stands(shown: VisibleState): boolean {
  const pill =
    shown.phase === "resting" ||
    shown.phase === "listening" ||
    shown.phase === "transcribing" ||
    shown.phase === "meeting";
  return pill && document.documentElement.dataset.stand === "true";
}

type Resting = Extract<VisibleState, { phase: "resting" }>;

/** What the resting pill says under the pointer: the key that dictates. Nothing standing up, where
 * words would lie across it, or with no key set. */
function hintWords(shown: Resting): string | null {
  if (!shown.pointed || !shown.key || stands(shown)) return null;
  return `${shown.hold ? "Hold" : "Press"} ${keyLabel(shown.key)} to talk`;
}

/** Nothing going on: the U's alone, or under the pointer the key that dictates. */
function restingRow(key: string, shown: Resting): DrawnRow {
  const words = hintWords(shown);
  const line = element("span", "line centred", ...(words ? [element("span", "words", words)] : []));
  line.setAttribute("aria-label", words ?? "Utter is ready");
  return { key, node: line };
}

/** How wide a meeting's clock is in its 12 pt type, its digits all as wide as 0. */
function clockWidth(clock: string): number {
  return textWidth(clock.replace(/\d/g, "0"), 500, 12);
}

/**
 * A recording meeting: the U's, which move as you speak, the upside-down ones as the call does, and how long it has run,
 * "12:04"; standing, the U's alone, with no number. A click anywhere opens the live transcript.
 */
function meetingRow(
  key: string,
  shown: Extract<VisibleState, { phase: "meeting" }>,
  standing: boolean,
): DrawnRow {
  const clock = standing ? null : tickingText("meeting-clock");
  const row = element("span", "line meeting", ...(clock ? [clock.node] : []));
  const update = (next: VisibleState) => {
    if (next.phase !== "meeting") return;
    clock?.set(next.clock);
    row.setAttribute("aria-label", `Meeting recording, ${next.clock}. Click to open the live transcript.`);
  };
  update(shown);
  return { key, node: row, refresh: update };
}

type Listening = Extract<VisibleState, { phase: "listening" }>;

/** A recording, its U's drawn under it: held, nothing more; hands-free, ✕ at the left end, which
 * throws it away, and ✓ at the right, which types it. */
function recordingRow(key: string, shown: Listening): DrawnRow {
  const line = shown.hands_free
    ? element(
        "span",
        "line split",
        roundButton("no", "dictation-discard", "Throw away", NO_KEY, glyph(CROSS)),
        roundButton("yes", "dictation-finish", "Type it", YES_KEY, glyph(CHECK)),
      )
    : element("span", "line");
  const update = (next: VisibleState) => {
    if (next.phase === "listening") line.setAttribute("aria-label", `Recording for ${next.clock}`);
  };
  update(shown);
  return { key, node: line, refresh: update };
}

/** Text of digits and colons, each digit that changes rising softly into its place. */
function tickingText(className: string) {
  const node = element("span", className);
  node.setAttribute("aria-hidden", "true");
  return {
    node,
    set(text: string) {
      if (text.length !== node.children.length) {
        node.replaceChildren(...[...text].map((one) => element("span", "digit", one)));
        return;
      }
      [...text].forEach((one, index) => {
        const digit = node.children[index];
        if (digit.textContent === one) return;
        digit.textContent = one;
        if (!STILL)
          digit.animate([{ opacity: 0, transform: "translateY(4px)" }, { opacity: 1, transform: "none" }], {
            duration: 320,
            easing: "cubic-bezier(0.22, 1, 0.36, 1)",
          });
      });
    },
  };
}

/** The keys that answer the pill while it asks, as this computer writes them. */
const MAC = navigator.userAgent.includes("Mac");
const YES_KEY = MAC ? "⌥↩" : "Alt+Enter";
/** How long a call is offered (`overlay::CALL_OFFER_TIME`). */
const OFFER_MS = 25_000;
const NO_KEY = MAC ? "⌥⎋" : "Alt+Esc";

/** A round button, `yes` white or `no` grey, named with its key when hovered. */
function roundButton(
  kind: "yes" | "no",
  action: string,
  name: string,
  key: string,
  ...marks: Element[]
): HTMLButtonElement {
  const button = element("button", `round ${kind}`);
  button.append(...marks);
  button.type = "button";
  button.dataset.action = action;
  button.title = `${name}  ${key}`;
  button.setAttribute("aria-label", `${name} (${key})`);
  button.setAttribute("aria-keyshortcuts", MAC ? (key === YES_KEY ? "Alt+Enter" : "Alt+Escape") : key.replace("Esc", "Escape"));
  return button;
}

/**
 * A notice: the headline, and under it the detail in smaller grey type; a problem's headline in
 * the late colour. Past the widest panel the words wrap, at their own width so the panel's size
 * while it morphs never counts.
 */
function noticeRow(
  key: string,
  shown: Extract<VisibleState, { phase: "notice" }>,
): DrawnRow {
  const headline = element("strong", undefined, shown.headline);
  const detail = shown.detail ? [element("span", "detail", shown.detail)] : [];
  const width = capsule.noticeWidth(noticeWidth(shown));
  const text = element("span", "notice-text", headline, ...detail);
  text.style.width = `${capsule.noticeTextWidth(width)}px`;
  const classes = ["notice", shown.kind, shown.opens && "opens"].filter(Boolean).join(" ");
  const card = element("span", classes, text);
  card.style.width = `${width}px`;
  return { key, node: card };
}

type Refused = Extract<VisibleState, { phase: "meetingRefused" }>;

const REFUSED_WORDS = "The meeting did not start.";
/** What the button that sees to a refusal says. */
const FIX_WORDS: Record<Refused["fix"], string> = { allowMicrophone: "Allow it", tryAgain: "Try again" };

/** How wide a refusal's wider line comes to, and its button. */
function refusalWidth(shown: Refused): number {
  return Math.max(textWidth(REFUSED_WORDS, 500, 13), textWidth(shown.why, 400, 12));
}

function fixWidth(shown: Refused): number {
  return capsule.fixWidth(textWidth(FIX_WORDS[shown.fix], 500, 12));
}

/** A meeting that did not start: ✕, why, and the button that sees to it. */
function refusalRow(key: string, shown: Refused): DrawnRow {
  const button = fixWidth(shown);
  const text = element("span", "notice-text", element("strong", undefined, REFUSED_WORDS), element("span", "detail", shown.why));
  text.style.width = `${capsule.refusalTextWidth(refusalWidth(shown), button)}px`;
  const close = element("button", "round no", glyph(CROSS));
  close.dataset.action = "refusal-close";
  close.setAttribute("aria-label", "Close");
  const fix = element("button", "fix", FIX_WORDS[shown.fix]);
  fix.dataset.action = "refusal-fix";
  fix.style.width = `${button}px`;
  for (const one of [close, fix]) one.type = "button";
  const line = element("span", "refusal notice problem", close, text, fix);
  line.setAttribute("role", "alertdialog");
  line.setAttribute("aria-label", `${REFUSED_WORDS} ${shown.why}`);
  return { key, node: line };
}

/** How wide a notice's wider line comes to: the headline in 13 pt medium, or the detail in
 * 12 pt. */
function noticeWidth(
  shown: Extract<VisibleState, { phase: "notice" }>,
): number {
  const headline = textWidth(shown.headline, 500, 13);
  return shown.detail ? Math.max(headline, textWidth(shown.detail, 400, 12)) : headline;
}

/** How wide `text` is in `size` pt of the system font at `weight`, measured once each. */
const textWidths = new Map<string, number>();
let measure: CanvasRenderingContext2D | null = null;
function textWidth(text: string, weight: number, size: number): number {
  if (text === "") return 0;
  const key = `${weight} ${size} ${text}`;
  const known = textWidths.get(key);
  if (known !== undefined) return known;
  measure ??= document.createElement("canvas").getContext("2d");
  if (!measure) return text.length * size * 0.55;
  const family = getComputedStyle(document.documentElement)
    .getPropertyValue("--font-ui")
    .trim();
  measure.font = `${weight} ${size}px ${family || "system-ui"}`;
  const width = measure.measureText(text).width;
  textWidths.set(key, width);
  return width;
}

/** A call's offer in words. */
const OFFER_WORDS = "Record call?";

/**
 * A call's offer: ✕, "Record call?" and ✓, which records, in a ring that runs out as the offer
 * does. Nothing records without it; the offer running out or ✕ records nothing. The call's name is
 * read out, not shown.
 */
function offerRow(key: string, name: string): DrawnRow {
  const yes = roundButton("yes", "call-record", "Record", YES_KEY, ring(OFFER_MS), glyph(CHECK));
  yes.classList.add("timed");
  const line = element(
    "span",
    "line split",
    roundButton("no", "call-decline", "Not now", NO_KEY, glyph(CROSS)),
    element("span", "words", OFFER_WORDS),
    yes,
  );
  line.setAttribute("role", "alertdialog");
  line.setAttribute("aria-label", `${name} call. Record it? ${YES_KEY} records, ${NO_KEY} declines. Unanswered, nothing is recorded.`);
  line.title = "Unanswered, nothing is recorded.";
  return { key, node: line };
}

/** A ring that runs out in `lasts` milliseconds; under Reduce Motion a step each second. */
function ring(lasts: number): SVGSVGElement {
  const svg = glyph([["circle", { cx: "12", cy: "12", r: "11.25", pathLength: "1" }]]);
  svg.setAttribute("class", "ring");
  svg.firstElementChild?.animate([{ strokeDashoffset: 0 }, { strokeDashoffset: 1 }], {
    duration: lasts,
    easing: STILL ? `steps(${lasts / 1000})` : "linear",
    fill: "forwards",
  });
  return svg;
}

/** A stopped meeting's question in words: "Short meeting 0:12". */
function keepWords(
  shown: Extract<VisibleState, { phase: "keepMeeting" }>,
): string {
  return `${shown.headline} ${shown.clock}`;
}

/**
 * A short or silent meeting's question: what it was and how long in grey, ✕ discards and the
 * ✓ keeps. Nothing is written up until it is answered; no answer keeps it.
 */
function keepRow(
  key: string,
  shown: Extract<VisibleState, { phase: "keepMeeting" }>,
): DrawnRow {
  const words = element(
    "span",
    "words",
    `${shown.headline} `,
    element("span", "length", shown.clock),
  );
  const line = element(
    "span",
    "line split",
    roundButton("no", "meeting-discard", "Discard", NO_KEY, glyph(CROSS)),
    words,
    roundButton("yes", "meeting-keep", "Keep", YES_KEY, glyph(CHECK)),
  );
  line.setAttribute("role", "alertdialog");
  line.setAttribute("aria-label", `${keepWords(shown)}. Keep this meeting? Unanswered, it is kept.`);
  line.title = "Unanswered, it is kept.";
  return { key, node: line };
}

/** While Utter writes the words: a small ripple runs along the U's, no word; lying flat, the note after
 * them when there is one ("Taking longer than usual"). */
function writingRow(key: string, note: string | null): DrawnRow {
  const line = element("span", "line trailing", ...(note ? [element("span", "words", note)] : []));
  line.setAttribute("aria-label", note ?? "Writing");
  return { key, node: line };
}

/** An element with its class and children; text children are text, never markup. */
function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  className?: string,
  ...children: (Node | string)[]
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  node.append(...children);
  return node;
}

const SVG = "http://www.w3.org/2000/svg";

/** A cross: no thanks (icons on a 24-unit grid). */
const CROSS: GlyphPart[] = [["path", { d: "M6 6l12 12M18 6L6 18" }]];
/** A tick: yes, or done. */
const CHECK: GlyphPart[] = [["path", { d: "M5 12.5l4.5 4.5L19 7.5" }]];
type GlyphPart = [string, Record<string, string>];

/** One glyph in the text's colour. */
function glyph(parts: GlyphPart[]): SVGSVGElement {
  const svg = document.createElementNS(SVG, "svg");
  const attributes: Record<string, string> = {
    class: "icon",
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: "currentColor",
    "stroke-width": "1.75",
    "stroke-linecap": "round",
    "stroke-linejoin": "round",
    "aria-hidden": "true",
    focusable: "false",
  };
  for (const [name, value] of Object.entries(attributes))
    svg.setAttribute(name, value);
  for (const [tag, values] of parts) {
    const part = document.createElementNS(SVG, tag);
    for (const [name, value] of Object.entries(values))
      part.setAttribute(name, value);
    svg.append(part);
  }
  return svg;
}
