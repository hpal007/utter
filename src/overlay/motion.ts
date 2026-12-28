/**
 * The panel's motion: one shape and one line of tiny U's, kept from state to state, each number of
 * theirs on a spring, so nothing is ever swapped. The U's lie flat at rest; a voice lifts them into
 * one wave, each also bobbing on its own. Drawn at the display's own rate, and only while something
 * moves: a pill at rest, or a meeting while nobody speaks, takes no frames.
 */
import { LETTERS, centredPixels, letterPixels, type Drawn } from "./capsule";

/** What moves the U's: nothing, one voice, a meeting's two (you the U's, the call the upside-down
 * ones), or the ripple that runs along them while Utter writes. */
export type Moves = "still" | "voice" | "voices" | "writing";

/** The spring: it settles in about 0.4 s and barely passes its mark. */
const STIFFNESS = 300;
const DAMPING = 31;
/** The spring's own step in seconds, short enough to hold at any display rate. */
const SPRING_STEP = 1 / 240;
/** The longest a frame counts for, so a page that slept does not leap. */
const MAX_FRAME = 0.05;
/** Nearer than this to its mark and slower than this a second, a spring has settled. */
const SETTLED = 0.02;

/** Whether the person asked for less motion: the panel and the U's then take their place at
 * once, and while Utter writes the line breathes in place. */
export const STILL = window.matchMedia("(prefers-reduced-motion: reduce)").matches;

const MIDDLE = (LETTERS - 1) / 2;
/** How far the loudest voice's wave lifts the middle U, in points, and what share of that each U
 * bobs by itself. */
const SWING = 4.2;
const BOB = 0.42;

/** How high above the line U `index` is, of `SWING`, for the loudest voice at `time` seconds: one
 * wave along the line, the middle highest, and the U's own bob, at its own pace and from its own
 * start, so no two neighbours move together. */
export function voiceLift(index: number, time: number): number {
  const taper = 1 - 0.6 * ((index - MIDDLE) / MIDDLE) ** 2;
  const wave = Math.sin(time * 8 - index * 0.62);
  const bob = Math.sin(time * (9 + ((index * 3) % 5) * 1.3) + index * 2.4);
  return taper * wave + BOB * bob;
}

/** The same while Utter writes: one small ripple running from the first U to the last. */
export function writingLift(index: number, time: number): number {
  if (STILL) return 0.25 * Math.sin(time * 2);
  const head = ((time * 0.8) % 1) * (LETTERS + 6) - 3;
  return 0.6 * Math.exp(-(((index - head) / 1.5) ** 2));
}

/** How strongly U `index` shows with `count` of them showing, counted from the middle. */
export function shownOf(index: number, count: number): number {
  return Math.min(1, Math.max(0, (count + 1) / 2 - Math.abs(index - MIDDLE)));
}

/** What is on a spring, along the pill and across it. */
type Numbers = {
  width: number;
  height: number;
  radius: number;
  at: number;
  count: number;
  alpha: number;
};
const NAMES = ["width", "height", "radius", "at", "count", "alpha"] as const;

const numbers = ({ size, letters }: Drawn): Numbers => ({ ...size, ...letters });

/** The canvas's side: the longest line of U's and a little more, lying or standing. It moves
 * along the pill with them. */
const CANVAS = 60;
/** How quickly the U's follow a voice: up at once, down slowly, as a meter falls. */
const RISE_PER_SECOND = 14;
const FALL_PER_SECOND = 5;
/** A voice this share of its loudest already lifts the wave all the way. */
const FULL_AT = 0.8;

/** The panel's shape and U's, moving `card` and drawing on the canvas it adds to it. */
export class Motion {
  readonly canvas = document.createElement("canvas");
  private readonly context = this.canvas.getContext("2d");
  private now: Numbers | null = null;
  private speed: Numbers = { width: 0, height: 0, radius: 0, at: 0, count: 0, alpha: 0 };
  private goal: Numbers | null = null;
  /** How strongly each moves the line now, 0 to 1: the voice of the U's, that of the upside-down
   * ones, and the writing ripple. */
  private readonly strength = { upright: 0, flipped: 0, writing: 0 };
  private lifts = new Array<number>(LETTERS).fill(0);
  private moves: Moves = "still";
  private standing = false;
  private scale = 0;
  private frame = 0;
  private last = 0;

  constructor(
    private readonly card: HTMLElement,
    private readonly levels: () => { you: number; them: number },
  ) {
    this.canvas.className = "letters";
    this.canvas.setAttribute("aria-hidden", "true");
    this.onNewScale();
  }

  /** Draws again when the display's scale changes under a pill at rest, which takes no frames. */
  private onNewScale() {
    window
      .matchMedia(`(resolution: ${window.devicePixelRatio || 1}dppx)`)
      .addEventListener("change", () => {
        if (!this.canvas.isConnected) return;
        this.paint();
        this.onNewScale();
      }, { once: true });
  }

  /** Moves to `drawn`; at once when the panel is only now coming up (`jump`). */
  to(drawn: Drawn, moves: Moves, standing: boolean, jump: boolean) {
    this.goal = numbers(drawn);
    this.moves = moves;
    this.standing = standing;
    if (jump || STILL || !this.now) {
      this.now = { ...this.goal };
      for (const name of NAMES) this.speed[name] = 0;
      if (jump) {
        this.strength.upright = this.strength.flipped = this.strength.writing = 0;
        this.lifts.fill(0);
      }
      this.paint();
    }
    this.wake();
  }

  /** Draws from now until everything has settled. */
  wake() {
    if (this.frame !== 0) return;
    this.last = 0;
    this.frame = requestAnimationFrame(this.tick);
  }

  stop() {
    cancelAnimationFrame(this.frame);
    this.frame = 0;
  }

  private readonly tick = (time: number) => {
    const step = this.last === 0 ? 1 / 60 : Math.min((time - this.last) / 1000, MAX_FRAME);
    this.last = time;
    const springing = this.spring(step);
    const swaying = this.sway(time / 1000, step);
    this.paint();
    this.frame = springing || swaying ? requestAnimationFrame(this.tick) : 0;
  };

  /** Moves every spring by `step` seconds; whether any still moves. */
  private spring(step: number): boolean {
    const { now, goal } = this;
    if (!now || !goal) return false;
    const steps = Math.max(1, Math.round(step / SPRING_STEP));
    const each = step / steps;
    let moving = false;
    for (const name of NAMES) {
      for (let done = 0; done < steps; done += 1) {
        this.speed[name] += ((goal[name] - now[name]) * STIFFNESS - this.speed[name] * DAMPING) * each;
        now[name] += this.speed[name] * each;
      }
      if (Math.abs(goal[name] - now[name]) < SETTLED && Math.abs(this.speed[name]) < SETTLED) {
        now[name] = goal[name];
        this.speed[name] = 0;
      } else moving = true;
    }
    return moving;
  }

  /** Lifts every U to where it is at `time`; whether any still moves. */
  private sway(time: number, step: number): boolean {
    const { you, them } = this.levels();
    const voice = (level: number) => Math.min(1, level / FULL_AT);
    const goals = { upright: 0, flipped: 0, writing: this.moves === "writing" ? 1 : 0 };
    if (this.moves === "voice") goals.upright = goals.flipped = voice(you);
    if (this.moves === "voices") {
      goals.upright = voice(you);
      goals.flipped = voice(them);
    }
    let moving = false;
    for (const name of ["upright", "flipped", "writing"] as const) {
      const [was, goal] = [this.strength[name], goals[name]];
      const pace = goal > was ? RISE_PER_SECOND : FALL_PER_SECOND;
      const next = was + (goal - was) * (1 - Math.exp(-step * pace));
      this.strength[name] = goal === 0 && next < SETTLED ? 0 : next;
      if (this.strength[name] > 0) moving = true;
    }
    const { upright, flipped, writing } = this.strength;
    this.lifts = this.lifts.map(
      (_, index) =>
        (index % 2 === 0 ? upright : flipped) * voiceLift(index, time) +
        writing * writingLift(index, time),
    );
    return moving;
  }

  private paint() {
    const { now, context, card } = this;
    if (!now || !context) return;
    // The display's scale, which a move to another screen changes.
    const scale = window.devicePixelRatio || 1;
    // At a whole scale a settled panel is on whole pixels as it is; between them it is put there.
    const between = !Number.isInteger(scale);
    const width = between ? centredPixels(now.width, scale, window.innerWidth * scale) : now.width * scale;
    const height = between ? Math.round(now.height * scale) : now.height * scale;
    card.style.width = `${width / scale}px`;
    card.style.height = `${height / scale}px`;
    card.style.borderRadius = `${Math.min(now.radius, now.height / 2, now.width / 2)}px`;
    card.style.setProperty("--hairline", between ? `${1 / scale}px` : "0.5px");
    const side = 2 * Math.round((CANVAS * scale) / 2);
    if (scale !== this.scale) {
      this.scale = scale;
      this.canvas.width = this.canvas.height = side;
      this.canvas.style.width = this.canvas.style.height = `${side / scale}px`;
    }
    // The canvas, around the panel's middle, moves by whole points, or by whole pixels where those
    // are not the same, and what is left is drawn.
    const along = now.at * scale;
    const shift = between ? Math.round(along) : Math.round(now.at) * scale;
    const [x, y] = this.standing ? [0, shift] : [shift, 0];
    const start = (room: number) => (between ? Math.ceil((room - side) / 2) : (room - side) / 2);
    this.canvas.style.left = `${(start(width) + x) / scale}px`;
    this.canvas.style.top = `${(start(height) + y) / scale}px`;
    context.setTransform(1, 0, 0, 1, 0, 0);
    context.clearRect(0, 0, side, side);
    if (now.alpha <= 0) return;
    const letter = letterPixels(scale);
    context.strokeStyle = "#ffffff";
    context.lineWidth = letter.stroke;
    context.lineCap = "round";
    // The line's middle, along it and across, moved so the U's sides fall on whole pixels.
    const settle = (at: number, size: number) => Math.round(at - size / 2) + size / 2;
    const middle = settle(side / 2 + along - shift, letter.width + letter.stroke);
    const across = settle(side / 2, letter.height + letter.stroke);
    // Standing, the whole line turns: it runs down the pill and its wave goes across.
    if (this.standing) {
      context.translate(across, middle);
      context.rotate(Math.PI / 2);
    } else context.translate(middle, across);
    this.lifts.forEach((lift, index) => {
      context.globalAlpha = Math.min(1, now.alpha) * shownOf(index, now.count);
      if (context.globalAlpha > 0)
        drawLetter(context, letter, (index - MIDDLE) * letter.pitch, -lift * SWING * scale, index % 2 === 1);
    });
  }
}

/** One U, `letter`'s size, with its middle at `x`, `y`, upside down when `flipped`. */
function drawLetter(
  context: CanvasRenderingContext2D,
  letter: { width: number; height: number },
  x: number,
  y: number,
  flipped: boolean,
) {
  const radius = letter.width / 2;
  const way = flipped ? -1 : 1;
  const open = y - (way * letter.height) / 2;
  const round = y + way * (letter.height / 2 - radius);
  context.beginPath();
  context.moveTo(x - radius, open);
  context.lineTo(x - radius, round);
  context.arc(x, round, radius, Math.PI, 0, !flipped);
  context.lineTo(x + radius, open);
  context.stroke();
}
