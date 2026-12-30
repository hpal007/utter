/**
 * The circle that shows while Utter records: it rises from the screen's bottom edge, or grows where it
 * was dropped, its bars following the voice, and leaves the same way. The bars stand up for you and
 * hang down for the call; a dictation's do both alike, and its circle opens into a pill for its words
 * (`words.ts`). A meeting's has its clock under them, and takes
 * a click or a drag, which Rust follows. Drawn at the display's own rate, and only while something
 * moves.
 */
import { type CircleSound, type CircleState, type CircleWords, commands } from "../bindings";
import { Voice } from "../overlay/voice";
import {
  BARS,
  DROP,
  LOCK,
  MEETING_BARS,
  RISE,
  SIZE,
  barHeight,
  barPixels,
  bump,
  drop,
  grey,
  pull,
  spring,
} from "./shape";
import { Words } from "./words";

/** Whether the person asked for less motion: the circle then fades in and out in its place. */
const STILL = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
/** The longest a frame counts for, so a page that slept does not leap. */
const MAX_FRAME = 0.05;
/** How quickly the bars follow a voice: up at once, down slowly, as a meter falls. */
const RISE_PER_SECOND = 16;
const FALL_PER_SECOND = 7;
/** A voice quieter than this moves nothing. */
const SILENT = 0.004;

const LABELS = { held: "Recording", locked: "Recording, locked", meeting: "Recording a meeting" };

export class Circle {
  private readonly disc = document.createElement("div");
  /** The bars and a meeting's clock, at the right end of the pill. */
  private readonly face = document.createElement("div");
  private readonly words = new Words(STILL);
  private readonly canvas = document.createElement("canvas");
  private readonly context = this.canvas.getContext("2d");
  private readonly clock = document.createElement("span");
  private readonly you = new Voice();
  private readonly them = new Voice();
  private shown: CircleState = { up: false, look: "held", rises: true, base: 0, arrival: 0 };
  private readonly up = { at: 0, speed: 0 };
  private readonly lock = { at: 0, speed: 0 };
  private readonly levels = { you: 0, them: 0 };
  private frame = 0;
  private last = 0;

  constructor(root: HTMLElement) {
    this.disc.className = "circle";
    this.disc.setAttribute("role", "status");
    this.canvas.setAttribute("aria-hidden", "true");
    this.clock.className = "clock";
    this.face.className = "face";
    this.face.append(this.canvas, this.clock);
    this.disc.append(this.words.view, this.face);
    this.disc.addEventListener("pointerdown", (event) => {
      if (event.button === 0) void commands.circlePress();
    });
    root.append(this.disc);
  }

  /** What Rust says to show. */
  state(next: CircleState) {
    const lit = next.look === "held" ? 0 : 1;
    // In a new place it comes in afresh.
    if (next.arrival !== this.shown.arrival) this.up.at = this.up.speed = 0;
    if (next.up && (!this.shown.up || next.arrival !== this.shown.arrival)) {
      this.lock.at = lit;
      this.lock.speed = 0;
    }
    if (next.up && (!this.shown.up || next.look !== this.shown.look)) {
      // A dictation locking goes on with the voice it has.
      const goesOn = this.shown.up && this.shown.look !== "meeting" && next.look !== "meeting";
      if (!goesOn) {
        this.you.forget();
        this.them.forget();
        this.levels.you = this.levels.them = 0;
      }
    }
    // A new dictation, also one that takes a meeting's circle. A meeting's closes the pill, at once
    // under Reduce Motion.
    const begins = next.look === "meeting" ? STILL : !this.speaking;
    if (next.up && begins) this.words.clear();
    // On its way down it keeps the colour it had.
    this.shown = next.up ? next : { ...this.shown, up: false };
    this.disc.classList.toggle("up", next.up);
    this.disc.classList.toggle("meeting", this.shown.look === "meeting");
    this.disc.setAttribute("aria-label", next.up ? LABELS[next.look] : "");
    this.wake();
  }

  /** The newest levels, and a meeting's clock. */
  hear({ you, them, clock }: CircleSound) {
    if (!this.shown.up) return;
    if (clock !== "" && this.clock.textContent !== clock) {
      this.clock.textContent = clock;
      // Past an hour it has more to fit.
      this.clock.classList.toggle("long", clock.length > 5);
    }
    const now = performance.now();
    this.you.take(you ?? 0, now);
    this.them.take(them ?? 0, now);
    this.wake();
  }

  /** The newest words of a dictation. */
  say(words: CircleWords) {
    if (!this.speaking) return;
    this.words.hear(words, performance.now() / 1000);
    this.wake();
  }

  /** Whether a dictation shows, so its words may. */
  private get speaking(): boolean {
    return this.shown.up && this.shown.look !== "meeting";
  }

  private wake() {
    if (this.frame !== 0) return;
    this.last = 0;
    this.frame = requestAnimationFrame(this.tick);
  }

  private readonly tick = (time: number) => {
    const step = this.last === 0 ? 1 / 60 : Math.min((time - this.last) / 1000, MAX_FRAME);
    this.last = time;
    const { up, look } = this.shown;
    let moving = this.words.step(step, time / 1000, this.speaking);
    // A pill closes to the circle before it leaves.
    const stays = up || this.words.wide;
    const goals = { up: stays ? 1 : 0, lock: look === "held" ? 0 : 1 };
    if (STILL) {
      this.up.at = 1;
      this.lock.at = goals.lock;
    } else {
      moving = spring(this.up, goals.up, stays ? RISE : DROP, step) || moving;
      moving = spring(this.lock, goals.lock, LOCK, step) || moving;
    }
    for (const side of ["you", "them"] as const) {
      const goal = up ? this[side].level : 0;
      const pace = goal > this.levels[side] ? RISE_PER_SECOND : FALL_PER_SECOND;
      this.levels[side] += (goal - this.levels[side]) * (1 - Math.exp(-step * pace));
      if (goal === 0 && this.levels[side] < SILENT) this.levels[side] = 0;
      moving = moving || this.levels[side] > 0;
    }
    this.paint(time / 1000);
    this.frame = moving ? requestAnimationFrame(this.tick) : 0;
  };

  private paint(time: number) {
    const scale = window.devicePixelRatio || 1;
    // On whole pixels, so it is sharp where it rests at 125 and 150 % too.
    const whole = (points: number) => Math.round(points * scale) / scale;
    const base = this.shown.base ?? 0;
    const { rises, look } = this.shown;
    const down = rises ? whole(drop(this.up.at, base)) : 0;
    const size = rises ? 1 : Math.max(0, this.up.at);
    const narrow = pull(this.up);
    const swell = bump(this.lock);
    const { width, inset } = this.words.paint(time, this.speaking);
    // Whole pixels on both sides of the middle, so the bars rest on them too.
    const wide = SIZE + 2 * whole((width - SIZE) / 2);
    // Its width changes by as many points as the circle's would.
    const across = (swell - narrow) * (SIZE / wide);
    this.disc.style.width = `${wide}px`;
    this.face.style.right = `${whole(inset)}px`;
    this.disc.style.bottom = `${whole(base)}px`;
    this.disc.style.transform =
      `translateY(${down}px) scale(${(1 + across) * size}, ${(1 + narrow + swell) * size})`;
    const { canvas, context } = this;
    const side = Math.round(SIZE * scale);
    if (canvas.width !== side) canvas.width = canvas.height = side;
    if (!context) return;
    context.clearRect(0, 0, side, side);
    const shade = grey(this.lock.at);
    const bars = look === "meeting" ? MEETING_BARS : { size: 1, rise: 0 };
    context.fillStyle = `rgb(${shade}, ${shade}, ${shade})`;
    for (let index = 0; index < BARS; index += 1) {
      const { left, width } = barPixels(index, scale);
      const over = (barHeight(index, this.levels.you, time) / 2) * bars.size * scale;
      const under = (barHeight(index, this.levels.them, time) / 2) * bars.size * scale;
      context.beginPath();
      context.roundRect(left, side / 2 - bars.rise * scale - over, width, over + under, width / 2);
      context.fill();
    }
  }
}
