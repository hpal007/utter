/**
 * The overlay webview's panel: draws each overlay state Rust sends and reports the panel's size
 * back so Rust can test the pointer against it.
 */
import {
  commands,
  type OverlayState_Serialize as OverlayState,
} from "../bindings";
import * as capsule from "./capsule";

type VisibleState = Exclude<OverlayState, { phase: "hidden" }>;

/** The capsule's fade-out (`Overlay.css`), with a frame to spare. */
const FADE_OUT_MS = 500;

/**
 * The overlay as a small sand paper pill with a soft shadow, the same in light and dark.
 * While a dictation records it shows the voice as a line of fine lights; otherwise a status line or a notice's card. It morphs between sizes inside a fixed window, is
 * never focused, and takes clicks only where Rust lets it (tauri.md, "The recording overlay").
 * Rust tests the pointer against the size this reports. Plain DOM, no framework.
 */
export class Overlay {
  private readonly root: HTMLElement;
  /** The capsule while something is shown or fading; `null` once taken down. */
  private card: HTMLDivElement | null = null;
  private row: HTMLDivElement | null = null;
  private drawn: DrawnRow | null = null;
  private shown: VisibleState | null = null;
  private appeared = false;
  private entering = false;
  private enterFrames: number[] = [];
  /** How tall a notice's words come to, in points; 0 until measured. */
  private textHeight = 0;
  private level = 0;
  /** How much of the recording limit is used, 0 to 1. */
  private used = 0;
  /** A recording meeting's levels, you and the call, 0 to 1. */
  private voices = { you: 0, them: 0 };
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
    if (next.phase === "listening") {
      this.level = next.level ?? 0;
      this.used = next.used ?? 0;
    }
    if (next.phase === "meeting") this.voices = { you: next.you ?? 0, them: next.them ?? 0 };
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
      this.update();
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
    this.drawn?.stop();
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
      this.root.append(this.card);
    }
    if (!this.row) {
      this.row = element("div", "row");
      this.row.setAttribute("role", "status");
      this.row.setAttribute("aria-live", "polite");
      this.card.replaceChildren(this.row);
    }
    this.drawRow(shown);
  }

  /** The status line; a recording's line keeps its meter and updates its clock in place. */
  private drawRow(shown: VisibleState) {
    if (!this.row) return;
    // A recording keeps its wave across levels and clocks; going hands-free draws it afresh.
    // Standing up or lying down draws it afresh too.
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
    this.drawn?.stop();
    this.drawn = rowFor(shown, () => this.level, () => this.used, () => this.voices, key);
    this.row.replaceChildren(...this.drawn.nodes);
  }

  /** Lays the capsule out, then measures the lines it holds and lays it out again if they changed. */
  private render(measure: boolean) {
    this.update();
    if (measure && this.measure()) this.update();
  }

  /** How tall a notice's words come to, at their own width; true when that changed. */
  private measure(): boolean {
    let height = this.textHeight;
    if (this.shown?.phase === "notice") {
      const text = this.row?.querySelector<HTMLElement>(".notice-text");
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
    const phase = this.shown?.phase;
    const size = sizeOf(this.shown, this.textHeight);
    const visible = this.appeared && !this.entering;
    card.className = [
      "capsule",
      phase === "notice" && "card",
      this.shown !== null && stands(this.shown) && "standing",
      visible && "appeared",
      this.entering && "entering",
    ]
      .filter(Boolean)
      .join(" ");
    card.style.width = `${size.width}px`;
    card.style.height = `${size.height}px`;
    card.style.borderRadius = `${size.radius}px`;
    const margin = capsule.MARGIN;
    card.style.setProperty("--margin", `${margin}px`);
    if (!visible) {
      this.reported = "";
      return;
    }
    // The edge it grows from is in it so a move between the screen's halves re-sends the size.
    const edge = document.documentElement.dataset.down ?? "";
    const reported = `${size.width} ${size.height} ${size.radius} ${margin} ${edge}`;
    if (reported === this.reported) return;
    this.reported = reported;
    void commands.overlayCapsule(size.width, size.height, size.radius, margin);
  }
}

/** Whether `a` and `b` draw the same, levels aside. */
function sameView(a: VisibleState | null, b: VisibleState): boolean {
  if (a === null || a.phase !== b.phase) return false;
  if (a.phase === "listening" && b.phase === "listening") {
    return (
      a.clock === b.clock &&
      a.seconds === b.seconds &&
      a.countdown === b.countdown &&
      a.hands_free === b.hands_free
    );
  }
  if (a.phase === "meeting" && b.phase === "meeting") return a.clock === b.clock;
  return JSON.stringify(a) === JSON.stringify(b);
}

function sizeOf(shown: VisibleState | null, measured: number): capsule.Size {
  switch (shown?.phase) {
    case "listening":
      return capsule.listening(shown.countdown, shown.hands_free, stands(shown));
    case "transcribing":
      return capsule.transcribing(shown.note ? lineText(shown.note) : null, stands(shown));
    case "notice":
      return capsule.notice(noticeWidth(shown), measured);
    case "callOffer":
      // Room for the seconds left, shown as the offer runs out.
      return capsule.question(lineText(OFFER_WORDS, " 10s"));
    case "keepMeeting":
      return capsule.question(lineText(`${shown.headline} `, shown.clock));
    case "meeting":
      return capsule.meeting(
        clockWidth(shown.clock),
        stands(shown),
        shown.clock.split(":").length,
      );
    default:
      return capsule.listening();
  }
}

/** How wide a line's words are in its 13 pt type: the words in medium, as the pill draws them,
 * then any grey figure after them (a clock, a length) in regular. */
function lineText(words: string, figure = ""): number {
  // The figure is drawn with digits all as wide as 0, so it never moves as it counts.
  return textWidth(words, 500, 13) + textWidth(figure.replace(/\d/g, "0"), 400, 13);
}

/** Nodes drawn in the row, what stops their timers, and how a recording's row updates. */
type DrawnRow = {
  key: string;
  nodes: Node[];
  stop: () => void;
  refresh?: (shown: VisibleState) => void;
};

/** The status line for `shown`: what the panel is doing. */
function rowFor(
  shown: VisibleState,
  level: () => number,
  used: () => number,
  voices: () => Voices,
  key: string,
): DrawnRow {
  switch (shown.phase) {
    case "listening":
      return shown.hands_free
        ? handsFreeRow(key, shown, used, stands(shown))
        : heldRow(key, shown, level, stands(shown));
    case "transcribing":
      return writingRow(key, stands(shown) ? null : shown.note, stands(shown));
    case "callOffer":
      return offerRow(key, shown.name);
    case "keepMeeting":
      return keepRow(key, shown);
    case "notice":
      return noticeRow(key, shown);
    case "meeting":
      return meetingRow(key, shown, voices, stands(shown));
  }
}

/** Whether `shown` stands up: a dictation's or a meeting's pill, while the overlay sits on a side
 * or in the middle of the screen (Rust's look, `data-stand` on `<html>`). Everything else lies
 * flat wherever it is. */
function stands(shown: VisibleState): boolean {
  const pill =
    shown.phase === "listening" || shown.phase === "transcribing" || shown.phase === "meeting";
  return pill && document.documentElement.dataset.stand === "true";
}

/** A recording meeting's two levels, 0 to 1: you (the microphone) and the call. */
type Voices = { you: number; them: number };

/** How wide a meeting's clock is in its 12 pt type, its digits all as wide as 0. */
function clockWidth(clock: string): number {
  return textWidth(clock.replace(/\d/g, "0"), 500, 12);
}

/**
 * A recording meeting: a breathing dot, a line of two voices (you on the top row, the call on the
 * bottom, each growing from the middle as that side speaks) and how long it has run, "12:04",
 * each digit rolling up to the next. A click anywhere opens the live transcript.
 */
function meetingRow(
  key: string,
  shown: Extract<VisibleState, { phase: "meeting" }>,
  voices: () => Voices,
  standing: boolean,
): DrawnRow {
  const dot = element("span", "meeting-dot");
  dot.setAttribute("aria-hidden", "true");
  const you = follower(() => voices().you);
  const them = follower(() => voices().them);
  const middle = (capsule.MEETING_COLUMNS - 1) / 2;
  const line = lightLine(
    capsule.MEETING_COLUMNS,
    VOICE_EASE,
    (step) => {
      const reach = [you(step), them(step)].map((level) => (level * capsule.MEETING_COLUMNS) / 2);
      return (column, row) => Math.abs(column - middle) < reach[row];
    },
    standing,
  );
  const clock = meetingClock(standing);
  const row = element("span", "line meeting", dot, line.node, clock.node);
  const update = (next: VisibleState) => {
    if (next.phase !== "meeting") return;
    clock.set(next.clock);
    row.setAttribute("aria-label", `Meeting recording, ${next.clock}. Click to open the live transcript.`);
  };
  update(shown);
  return { key, nodes: [row], stop: line.stop, refresh: update };
}

/** A digit's line in the meeting's clock (`Overlay.css`, `.meeting-clock`). */
const MEETING_DIGIT_HEIGHT = 14;

/** A meeting's clock: "12:04" on one line lying flat; standing, its parts stacked, minutes over
 * seconds, the hours above past an hour, so no number ever lies on its side. */
function meetingClock(standing: boolean) {
  const node = element("span", standing ? "meeting-clock stack" : "meeting-clock");
  node.setAttribute("aria-hidden", "true");
  let parts: ReturnType<typeof rollingText>[] = [];
  return {
    node,
    set(clock: string) {
      const texts = standing ? clock.split(":") : [clock];
      if (texts.length !== parts.length) {
        parts = texts.map(() => rollingText("part", MEETING_DIGIT_HEIGHT));
        node.replaceChildren(...parts.map((part) => part.node));
      }
      texts.forEach((text, index) => parts[index]?.set(text));
    },
  };
}

type Listening = Extract<VisibleState, { phase: "listening" }>;

/** The seconds in "m:ss", as Rust writes a recording's clock. */
function secondsOf(clock: string): number {
  const [minutes, seconds] = clock.split(":").map(Number);
  return (minutes || 0) * 60 + (seconds || 0);
}

/** A held recording: the voice's line alone; in its last 30 s the seconds left beside it, in
 * the late colour. */
function heldRow(
  key: string,
  shown: Listening,
  level: () => number,
  standing: boolean,
): DrawnRow {
  const line = element("span", "line centred");
  const voice = voiceView(level, standing);
  const left = element("span", "clock countdown");
  if (!standing) left.style.width = `${capsule.COUNTDOWN_SLOT}px`;
  line.append(voice.node, left);
  const update = (next: VisibleState) => {
    if (next.phase !== "listening") return;
    const seconds = secondsOf(next.clock);
    left.hidden = !next.countdown;
    // Standing, the seconds alone, so the number reads upright under the line.
    left.textContent = next.countdown ? (standing ? `${seconds}` : `${seconds}s left`) : "";
    line.setAttribute(
      "aria-label",
      next.countdown ? `Recording, ${seconds} seconds left` : `Recording for ${next.clock}`,
    );
  };
  update(shown);
  return { key, nodes: [line], stop: voice.stop, refresh: update };
}

/** A hands-free recording: ✕ at the left end throws it away, then a line that fills as the
 * recording uses up its limit, and at the right end the seconds it has run in the round yes
 * button, which types it. In the last 30 s the line and the button take the late colour. */
function handsFreeRow(
  key: string,
  shown: Listening,
  used: () => number,
  standing: boolean,
): DrawnRow {
  const fill = fillView(used, standing);
  const seconds = rollingText("count", DIGIT_HEIGHT);
  const yes = roundButton("yes", "dictation-finish", "Type it", YES_KEY, seconds.node);
  yes.classList.add("seconds");
  const line = element(
    "span",
    "line split",
    roundButton("no", "dictation-discard", "Throw away", NO_KEY, glyph(CROSS)),
    element("span", "middle", fill.node),
    yes,
  );
  const update = (next: VisibleState) => {
    if (next.phase !== "listening") return;
    seconds.set(String(Math.max(0, Math.floor(next.seconds))));
    line.classList.toggle("late", next.countdown);
    line.setAttribute(
      "aria-label",
      next.countdown
        ? `Recording, ${secondsOf(next.clock)} seconds left`
        : `Recording for ${next.seconds} seconds`,
    );
  };
  update(shown);
  return { key, nodes: [line], stop: fill.stop, refresh: update };
}

/** Text of digits and colons in small type (`className`, each digit `digitHeight` tall), each
 * digit rolling up to the next as it changes. */
function rollingText(className: string, digitHeight: number) {
  const node = element("span", className);
  node.setAttribute("aria-hidden", "true");
  let shown = "";
  return {
    node,
    set(text: string) {
      if (text === shown) return;
      const shape = (value: string) => value.replace(/\d/g, "0");
      if (shape(text) !== shape(shown)) {
        node.replaceChildren(
          ...[...text].map((character) => {
            if (!/\d/.test(character)) return element("span", "sep", character);
            const strip = element("span", "strip");
            for (let digit = 0; digit <= 9; digit += 1)
              strip.append(element("span", undefined, String(digit)));
            return element("span", "digit", strip);
          }),
        );
      }
      [...text].forEach((character, index) => {
        if (!/\d/.test(character)) return;
        const strip = node.children[index]?.firstElementChild as HTMLElement | null;
        if (strip) strip.style.transform = `translateY(${-Number(character) * digitHeight}px)`;
      });
      shown = text;
    },
  };
}

/** A digit's line in the seconds button (`Overlay.css`, `.count`). */
const DIGIT_HEIGHT = 12;

/** The keys that answer the pill while it asks, as this computer writes them. */
const MAC = navigator.userAgent.includes("Mac");
const YES_KEY = MAC ? "⌥↩" : "Alt+Enter";
/** How long a call is offered (`overlay::CALL_OFFER_TIME`). */
const OFFER_MS = 25_000;
const NO_KEY = MAC ? "⌥⎋" : "Alt+Esc";

/** A round button, `yes` dark or `no` grey, named with its key when hovered. */
function roundButton(
  kind: "yes" | "no",
  action: string,
  name: string,
  key: string,
  mark?: Element,
): HTMLButtonElement {
  const button = element("button", `round ${kind}`);
  if (mark) button.append(mark);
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
  return { key, nodes: [card], stop: () => {} };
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
 * A call's offer: ✕, "Record call?" and the dark ✓, which records. Nothing records without it;
 * the offer running out or ✕ records nothing. The call's name is read out, not shown.
 */
function offerRow(key: string, name: string): DrawnRow {
  // The seconds left, in grey for the last ten, as a recording's countdown is.
  const left = element("span", "clock");
  const started = Date.now();
  const tick = () => {
    const seconds = Math.ceil((OFFER_MS - (Date.now() - started)) / 1000);
    left.textContent = seconds <= 10 && seconds > 0 ? ` ${seconds}s` : "";
  };
  tick();
  const timer = window.setInterval(tick, 250);
  const line = element(
    "span",
    "line split",
    roundButton("no", "call-decline", "Not now", NO_KEY, glyph(CROSS)),
    element("span", "words", OFFER_WORDS, left),
    roundButton("yes", "call-record", "Record", YES_KEY, glyph(CHECK)),
  );
  line.setAttribute("role", "alertdialog");
  line.setAttribute("aria-label", `${name} call. Record it? ${YES_KEY} records, ${NO_KEY} declines. Unanswered, nothing is recorded.`);
  line.title = "Unanswered, nothing is recorded.";
  return { key, nodes: [line], stop: () => window.clearInterval(timer) };
}

/** A stopped meeting's question in words: "Short meeting 0:12". */
function keepWords(
  shown: Extract<VisibleState, { phase: "keepMeeting" }>,
): string {
  return `${shown.headline} ${shown.clock}`;
}

/**
 * A short or silent meeting's question: what it was and how long in grey, ✕ discards and the
 * dark ✓ keeps. Nothing is written up until it is answered; no answer keeps it.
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
  return { key, nodes: [line], stop: () => {} };
}

/** A view with its own timers. */
type AnimatedView = { node: Element; stop: () => void };

/** How often the line takes the voice's level: 20 times a second. */
const SAMPLE_SECONDS = 1 / 20;
/** The level is scaled to the quietest and loudest of the last 30 samples (1.5 s), at least
 * `STRETCH_FLOOR` apart, so speech fills the line whatever the voice and the room. */
const STRETCH_SAMPLES = 30;
const STRETCH_FLOOR = 0.3;
/** How fast the shown level follows the voice: quick up, slower down, as a meter. */
const RISE = 0.45;
const FALL = 0.12;
/** How far a light moves toward lit or unlit each frame: the voice's quickly, the filling
 * line's slowly, so each new light fades in. */
const VOICE_EASE = 0.35;
const FILL_EASE = 0.08;

/** Whether the person asked for less motion: lights then snap, and the writing sweep pulses in
 * place. */
const STILL = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/**
 * A line of fine square lights, `columns` across and two rows down, each light easing toward lit
 * or unlit at `ease` a frame; only lit lights are drawn, in the canvas's own colour (its CSS
 * `color`, so a class can change it). `lit` says each frame which lights should be lit.
 */
function lightLine(
  columns: number,
  ease: number,
  lit: (step: number) => (column: number, row: number) => boolean,
  standing = false,
): AnimatedView {
  const long = capsule.lightsWidth(columns);
  const short = capsule.LINE_HEIGHT;
  // Standing, the line runs top to bottom: its columns go down and its rows across.
  const [width, height] = standing ? [short, long] : [long, short];
  const { canvas, context, scale } = meterCanvas(width, height);
  canvas.setAttribute("aria-hidden", "true");
  const pitch = capsule.FINE_LIGHT + capsule.FINE_GAP;
  const rows = capsule.LINE_ROWS;
  const shown = new Array<number>(columns * rows).fill(0);
  const paint = () => {
    if (!context) return;
    context.setTransform(scale, 0, 0, scale, 0, 0);
    context.clearRect(0, 0, width, height);
    context.fillStyle = getComputedStyle(canvas).color;
    for (let row = 0; row < rows; row += 1)
      for (let column = 0; column < columns; column += 1) {
        const alpha = shown[row * columns + column];
        if (alpha < 0.02) continue;
        context.globalAlpha = alpha;
        const [x, y] = standing ? [row * pitch, column * pitch] : [column * pitch, row * pitch];
        context.fillRect(x, y, capsule.FINE_LIGHT, capsule.FINE_LIGHT);
      }
    context.globalAlpha = 1;
  };
  const stop = frames((_time, step) => {
    const on = lit(step);
    const rate = STILL ? 1 : ease;
    for (let row = 0; row < rows; row += 1)
      for (let column = 0; column < columns; column += 1) {
        const index = row * columns + column;
        shown[index] += ((on(column, row) ? 1 : 0) - shown[index]) * rate;
      }
    paint();
  });
  return { node: canvas, stop };
}

/**
 * The voice as a line that grows from the middle out as loud as the voice is. The raw level moves
 * within a narrow band while someone speaks, so it is scaled between the quietest and loudest of
 * the last 1.5 s; it rises quickly and falls slowly, as a meter.
 */
function voiceView(level: () => number, standing: boolean): AnimatedView {
  const columns = capsule.VOICE_COLUMNS;
  const middle = (columns - 1) / 2;
  const follow = follower(level);
  return lightLine(
    columns,
    VOICE_EASE,
    (step) => {
      const reach = (follow(step) * columns) / 2;
      return (column) => Math.abs(column - middle) < reach;
    },
    standing,
  );
}

/**
 * While Utter writes the words: the voice's line with one light sweeping along it and fading
 * behind, about once a second; under Reduce Motion the middle lights pulse in place.
 */
function sweepView(standing: boolean): AnimatedView {
  const columns = capsule.VOICE_COLUMNS;
  const middle = (columns - 1) / 2;
  let time = 0;
  return lightLine(
    columns,
    SWEEP_EASE,
    (step) => {
      time += step;
      if (STILL) {
        const on = Math.sin(time * 3) > 0;
        return (column) => on && Math.abs(column - middle) < 3;
      }
      const head = Math.floor(time * SWEEP_SPEED) % (columns + SWEEP_PAUSE);
      return (column) => column === head;
    },
    standing,
  );
}

/** The sweep's pace: lights a second, and the lights' worth of rest at the end of each pass. */
const SWEEP_SPEED = 30;
const SWEEP_PAUSE = 8;
/** How quickly a swept light fades in and out, which draws its trail. */
const SWEEP_EASE = 0.3;

/** While Utter writes the words: the voice's pill with its sweeping light, no word; lying flat,
 * the note after it when there is one ("Taking longer than usual"). */
function writingRow(key: string, note: string | null, standing: boolean): DrawnRow {
  const sweep = sweepView(standing);
  const line = element(
    "span",
    note ? "line" : "line centred",
    sweep.node,
    ...(note ? [element("span", "words", note)] : []),
  );
  line.setAttribute("aria-label", note ?? "Writing");
  return { key, nodes: [line], stop: sweep.stop };
}

/**
 * Follows a voice's `level` as a meter shows it: taken 20 times a second and scaled between the
 * quietest and loudest of the last 1.5 s, rising quickly and falling slowly. Each frame, given
 * the seconds since the last, says the level to show, 0 to 1.
 */
function follower(level: () => number): (step: number) => number {
  const history = new Array<number>(STRETCH_SAMPLES).fill(0);
  let since = 0;
  let shown = 0;
  return (step) => {
    since += step;
    while (since >= SAMPLE_SECONDS) {
      since -= SAMPLE_SECONDS;
      history.shift();
      history.push(Math.min(Math.max(level(), 0), 1));
    }
    const low = Math.min(...history);
    const span = Math.max(Math.max(...history) - low, STRETCH_FLOOR);
    const target = (history[history.length - 1] - low) / span;
    shown += (target - shown) * (target > shown ? RISE : FALL);
    return shown;
  };
}

/** A hands-free recording's line, lit from the left as the recording uses up its limit. */
function fillView(used: () => number, standing: boolean): AnimatedView {
  const columns = capsule.FILL_COLUMNS;
  return lightLine(
    columns,
    FILL_EASE,
    () => {
      const lit = Math.ceil(Math.min(Math.max(used(), 0), 1) * columns);
      return (column) => column < lit;
    },
    standing,
  );
}

/** A canvas `width` × `height` points at the display's scale, for the lights. */
function meterCanvas(width: number, height: number) {
  const canvas = element("canvas", "wave");
  const scale = window.devicePixelRatio || 1;
  canvas.width = Math.round(width * scale);
  canvas.height = Math.round(height * scale);
  canvas.style.width = `${width}px`;
  canvas.style.height = `${height}px`;
  return { canvas, context: canvas.getContext("2d"), scale };
}

/** Calls `draw` with the time and the seconds since the last call, about 30 times a second. */
function frames(draw: (time: number, step: number) => void): () => void {
  let frame = 0;
  let last = 0;
  const tick = (now: number) => {
    frame = requestAnimationFrame(tick);
    if (now - last < 1000 / 31) return;
    const step = last === 0 ? 1 / 30 : Math.min((now - last) / 1000, 0.1);
    last = now;
    draw(now / 1000, step);
  };
  frame = requestAnimationFrame(tick);
  return () => cancelAnimationFrame(frame);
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
