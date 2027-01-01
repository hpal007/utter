/**
 * The words of a live call flowing in. The speech model sends them in bursts, a word or a whole
 * line at a time; they are shown letter by letter at a steady pace, the newest few fading in, and
 * the transcript glides up under them. Scrolled back to read, it holds its place instead.
 */
import { el } from "./el";
import type { Live } from "./meetings";

/** How many of the newest letters are fading in. */
const FADE = 5;
/** Letters come at the pace that would show those waiting in this many seconds. */
const LAG = 0.6;
/** The slowest pace of a line already said, and of the last letters' fading in, a second. */
const SLOWEST = 12;
/** Lines that come this soon after the page opened were said before it, and are shown at once. */
const CATCH_UP_MS = 500;
/** Within this many pixels of its end, the transcript follows the words. */
const NEAR = 40;

/** Finds whole letters as they are read. A Hindi letter is often several characters (कि is क and
 * ि, क्ष three), which the page draws as one only while they stand together. */
const LETTERS = new Intl.Segmenter(undefined, { granularity: "grapheme" });

/** `text` where it has come to: what is fully dark, the letters fading in with the place each
 * starts at, and the rest. No letter is cut in two: one begun is there whole. */
export function parts(text: string, dark: number, shown: number): { dark: string; fading: { at: number; letter: string }[]; unseen: string } {
  const letters = LETTERS.segment(text);
  const from = letters.containing(Math.floor(dark))?.index ?? text.length;
  const fading: { at: number; letter: string }[] = [];
  let at = from;
  while (at < Math.min(text.length, shown)) {
    const letter = letters.containing(at)?.segment ?? text.slice(at);
    fading.push({ at, letter });
    at += letter.length;
  }
  return { dark: text.slice(0, from), fading, unseen: text.slice(at) };
}

/** A line being shown: its words, how many letters have come, how many of those are fully dark,
 * and the pace now. */
export interface Run {
  text: string;
  shown: number;
  dark: number;
  pace: number;
}

/** Moves `run` on by `seconds`. A line `said` to its end keeps a slowest pace; one still being
 * said eases as it catches up, so that it seldom stops before its next word. */
export function advance(run: Run, seconds: number, said: boolean) {
  const left = run.text.length - run.shown;
  const pace = Math.max(left / LAG, said && left > 0 ? SLOWEST : 0);
  run.pace += (pace - run.pace) * Math.min(1, seconds * 5);
  run.shown = Math.min(run.text.length, run.shown + run.pace * seconds);
  run.dark = Math.min(run.shown, Math.max(run.shown - FADE, run.dark + SLOWEST * seconds));
}

export class LiveWords {
  /** The lines being shown: `you` and `them` are what each side is saying, a number the line of
   * that place in the transcript, said but not all shown yet. */
  readonly runs = new Map<string, Run>();
  /** Whether the transcript follows the words, rather than being scrolled back. */
  following = true;
  private id: string | null = null;
  private openedAt = 0;
  private lines = 0;
  private root: HTMLElement | null = null;
  private jump: HTMLElement | null = null;
  /** Where the transcript was last put; found anywhere else, it was scrolled by hand. */
  private placed = 0;
  private frame = 0;
  private last = 0;

  /** The page opens on the call: what was said meanwhile is shown at once, from the newest. */
  open(now = performance.now()) {
    this.id = null;
    this.openedAt = now;
    this.following = true;
  }

  /** Takes in what `live` says now. A line said to its end goes on from where it had come to
   * while it was being said. */
  sync(live: Live, now = performance.now()) {
    if (this.id !== live.id) {
      this.id = live.id;
      this.runs.clear();
      this.lines = live.lines.length;
    }
    if (this.opening(now)) this.lines = live.lines.length;
    for (; this.lines < live.lines.length; this.lines++) {
      const line = live.lines[this.lines];
      const side = line.you ? "you" : "them";
      this.runs.set(String(this.lines), { ...(this.runs.get(side) ?? { shown: 0, dark: 0, pace: 0 }), text: line.text });
      this.runs.delete(side);
    }
    for (const side of ["you", "them"] as const) {
      const text = live.saying[side];
      const run = this.runs.get(side);
      if (!text) this.runs.delete(side);
      else if (run) run.text = text;
      else this.runs.set(side, { text, shown: 0, dark: 0, pace: 0 });
    }
  }

  /** The words of the line `key`: whole, or a place the letters come into. */
  words(key: string, text: string): HTMLElement {
    return this.runs.has(key) ? el("p", { "data-run": key }) : el("p", {}, text);
  }

  /** Goes on in the page just drawn: `box` is its transcript, `jump` its button back to now. */
  attach(box: HTMLElement, jump: HTMLElement) {
    this.root = box;
    this.jump = jump;
    jump.addEventListener("click", () => {
      this.placed = box.scrollTop;
      this.following = true;
      jump.hidden = true;
      this.run();
    });
    box.addEventListener("scroll", () => {
      if (box === this.root) this.scrolled();
    });
    jump.hidden = this.following;
    for (const [key, run] of this.runs) this.paint(key, run);
    box.scrollTop = this.following && this.opening() ? box.scrollHeight : this.placed;
    this.placed = box.scrollTop;
    this.run();
  }

  /** Goes on after rows of the transcript changed in place. */
  goOn() {
    for (const [key, run] of this.runs) this.paint(key, run);
    this.run();
  }

  /** Whether the page has only just opened, and what was said before is still coming in. */
  private opening(now = performance.now()): boolean {
    return now - this.openedAt < CATCH_UP_MS;
  }

  /** Follows the words, or holds, by where the transcript was scrolled to by hand. Asked for
   * before the page is drawn anew too, so that a scroll just made is not lost. */
  scrolled() {
    const box = this.root;
    if (!box?.isConnected || box.clientHeight === 0 || Math.abs(box.scrollTop - this.placed) <= 3) return;
    this.placed = box.scrollTop;
    this.following = box.scrollHeight - box.scrollTop - box.clientHeight <= NEAR;
    if (this.jump) this.jump.hidden = this.following;
    if (this.following) this.run();
  }

  /** Draws frame by frame until every letter is there and the transcript is at its end. */
  private run() {
    if (this.frame) return;
    this.last = performance.now();
    const next = (now: number) => {
      const seconds = Math.min(0.05, Math.max(0, now - this.last) / 1000);
      this.last = now;
      this.frame = this.step(seconds) ? requestAnimationFrame(next) : 0;
    };
    this.frame = requestAnimationFrame(next);
  }

  /** One frame; whether there is more to do. */
  private step(seconds: number): boolean {
    const box = this.root;
    if (!box?.isConnected || box.clientHeight === 0) return false;
    this.scrolled();
    const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
    let more = false;
    for (const [key, run] of this.runs) {
      const said = key !== "you" && key !== "them";
      if (still) run.shown = run.dark = run.text.length;
      else advance(run, seconds, said);
      this.paint(key, run);
      if (run.dark < run.text.length) more = true;
      else if (said) this.runs.delete(key);
    }
    if (!this.following) return more;
    const end = box.scrollHeight - box.clientHeight;
    const gap = end - this.placed;
    // Far from the end, as when the page opens, it goes there at once.
    const there = still || this.opening() || gap < 0.6 || gap > box.clientHeight;
    box.scrollTop = there ? end : this.placed + Math.max(0.5, gap * Math.min(1, seconds * 9));
    this.placed = box.scrollTop;
    return more || !there;
  }

  /** Draws a line as far as it has come. The rest is there unseen, so that a word does not start
   * on one row and hop to the next. */
  private paint(key: string, run: Run) {
    const place = this.root?.querySelector(`[data-run="${key}"]`);
    if (!place) return;
    const { dark, fading, unseen } = parts(run.text, run.dark, run.shown);
    const letters = fading.map(({ at, letter }) => {
      const span = el("span", {}, letter);
      span.style.opacity = String(Math.min(1, Math.max(0, (run.shown - at) / Math.max(1, run.shown - run.dark))));
      return span;
    });
    place.replaceChildren(dark, ...letters, el("span", { class: "unseen" }, unseen));
  }
}
