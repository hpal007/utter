/**
 * The words of a dictation while it is spoken. With the first of them the circle opens into a pill of
 * its own height, words on the left and its bars at the right end; it widens with them up to a limit,
 * past which they slide through it. New words are grey, as the model may still change them, and turn
 * white once they have stayed.
 */
import type { CircleWords } from "../bindings";
import { SIZE, type Spring, type Sprung, spring } from "./shape";

/** The widest the pill gets (`circle.rs` has room for it and its shadow). */
const WIDEST = 440;
/** What the pill has besides words: the room before them, the gap after them, and the bars (`Circle.css`). */
const BESIDES = 78;
/** The most words there is room for, in points. */
export const ROOM = WIDEST - BESIDES;
/** How far the bars move in from the pill's end, so both its ends look alike. */
const INSET = 6;
/** The pill is a whole pill, no longer the circle, once its words have this much. */
const OPENED = 40;
/** It widens and slides on the first, never past its mark, and closes on the second. */
const FLOW: Spring = { stiffness: 150, damping: 24 };
const CLOSE: Spring = { stiffness: 700, damping: 53 };
/** With less than this left to close, the pill may leave the screen. */
const NEARLY_CLOSED = 70;
/** How wide the words fade at an end where some are hidden. */
const FADE = 40;
/** In seconds: how long a word stays before it turns white, and takes to; how long it takes to come in,
 * after the one before it; and how fast the words go once the dictation is over. */
const SETTLE = 0.6;
const WHITEN = 0.4;
const COME = 0.2;
const APART = 0.05;
const MOST_APART = 0.24;
const GO = 0.07;
const GREY = 150;
/** The words kept on the page: past the second number, all but the first's worth of newest go. */
const KEPT = 40;
const MOST_KEPT = 60;

/** A word shown, and when it came, in seconds. */
export type Said = { text: string; born: number };

const clamp = (value: number) => Math.min(1, Math.max(0, value));

/** A word without its capitals and marks: one that only changes those is the same word. */
const bare = (word: string) => word.toLowerCase().replace(/[^\p{L}\p{N}\p{M}]/gu, "");

/** `old` made into `now`: the words that are still there keep their entry, and so the moment they came,
 * and the rest come in from `time`, one after another. */
export function follow<W extends Said>(old: W[], now: string[], time: number, make: (word: Said) => W): W[] {
  const from = old.map((word) => bare(word.text));
  const to = now.map(bare);
  // The longest run of words both have, in order.
  const same = Array.from({ length: from.length + 1 }, () => new Array<number>(to.length + 1).fill(0));
  for (let i = from.length - 1; i >= 0; i -= 1) {
    for (let j = to.length - 1; j >= 0; j -= 1) {
      same[i][j] = from[i] === to[j] ? same[i + 1][j + 1] + 1 : Math.max(same[i + 1][j], same[i][j + 1]);
    }
  }
  let i = 0;
  let fresh = 0;
  return now.map((text, j) => {
    while (i < from.length && from[i] !== to[j] && same[i + 1][j] >= same[i][j + 1]) i += 1;
    if (i < from.length && from[i] === to[j]) {
      const word = old[i];
      i += 1;
      word.text = text;
      return word;
    }
    const born = time + Math.min(MOST_APART, APART * fresh);
    fresh += 1;
    return make({ text, born });
  });
}

/** The pill for words `long` points: its width, how far it has opened (0 the circle, 1 a pill), and how
 * far the words are slid to the left. */
export function pill(long: number): { width: number; open: number; slid: number } {
  const open = clamp(long / OPENED);
  return {
    width: SIZE + Math.min(long, ROOM) + (BESIDES - SIZE) * open,
    open,
    slid: Math.max(0, long - ROOM),
  };
}

/** How long the pill makes room for: `need` points of words. While they fit it only grows, so a shorter
 * correction does not make it twitch. */
export function room(before: number, need: number): number {
  return need > ROOM ? need : Math.max(Math.min(before, ROOM), need);
}

/** A word's grey, 0 to 255, `age` seconds after it came. */
export function shade(age: number): number {
  return Math.round(GREY + (255 - GREY) * clamp((age - SETTLE) / WHITEN));
}

type Shown = Said & { mark: HTMLElement };

export class Words {
  /** The words' part of the pill, for the circle to hold. */
  readonly view = document.createElement("div");
  private readonly text = document.createElement("div");
  private words: Shown[] = [];
  /** How many words came before the first kept, and how many points they took. */
  private gone = 0;
  private goneLong = 0;
  private need = 0;
  private goal = 0;
  private slid = 0;
  private readonly long: Sprung = { at: 0, speed: 0 };
  /** When the words last changed, and when they were over, in seconds. */
  private changed = 0;
  private over = 0;

  constructor(private readonly still: boolean) {
    this.view.className = "view";
    this.view.setAttribute("aria-hidden", "true");
    this.text.className = "words";
    this.view.append(this.text);
  }

  /** Takes the last dictation's words away. */
  clear() {
    this.words = [];
    this.gone = this.goneLong = this.need = this.goal = this.slid = 0;
    if (this.still) this.long.at = this.long.speed = 0;
    this.text.replaceChildren();
  }

  /** The newest words, at `time` seconds. */
  hear({ first, words }: CircleWords, time: number) {
    // Ones already gone from the page are left out, and ones before what was sent stay as they are.
    const sent = words.slice(Math.max(0, this.gone - first));
    const before = this.words.slice(0, Math.max(0, first - this.gone));
    const after = follow(this.words.slice(before.length), sent, time, (word) => {
      const mark = document.createElement("span");
      return { ...word, mark };
    });
    this.words = [...before, ...after];
    this.changed = time;
    this.text.replaceChildren(...this.words.flatMap(({ mark }, index) => (index === 0 ? [mark] : [" ", mark])));
    this.write(time);
    if (this.words.length > MOST_KEPT) {
      const extra = this.words.length - KEPT;
      this.goneLong += this.words[extra].mark.offsetLeft;
      this.gone += extra;
      this.words = this.words.slice(extra);
      // The marks and spaces before the first word kept.
      for (let node = 0; node < extra * 2; node += 1) this.text.firstChild?.remove();
    }
  }

  /** Moves everything by `seconds`, to `time`, while the dictation is `up` or over; whether it still
   * moves. */
  step(seconds: number, time: number, up: boolean): boolean {
    if (up) {
      this.over = time;
      this.write(time);
      this.need = this.words.length === 0 ? 0 : this.goneLong + this.text.offsetWidth + 1;
      this.goal = room(this.goal, this.need);
    } else if (this.long.at > ROOM) {
      this.long.at = ROOM;
      this.long.speed = 0;
    }
    let moving = false;
    if (!this.still) moving = spring(this.long, up ? this.goal : 0, up ? FLOW : CLOSE, seconds);
    else if (up) this.long.at = this.goal;
    const newest = this.words.reduce((last, word) => Math.max(last, word.born), this.changed);
    const settling = this.words.length > 0 && time - newest < SETTLE + WHITEN;
    return moving || (up && settling) || (!up && time - this.over < GO);
  }

  /** Whether the pill is still too wide to leave the screen. */
  get wide(): boolean {
    return !this.still && this.long.at > NEARLY_CLOSED;
  }

  /** Draws the words; the pill's width, and how far its bars move in, in points. */
  paint(time: number, up: boolean): { width: number; inset: number } {
    const long = Math.max(0, this.long.at);
    const { width, open, slid } = pill(long);
    if (up) this.slid = slid;
    const hidden = this.need - this.slid - Math.min(long, ROOM);
    this.view.style.setProperty("--before", `${Math.min(FADE, this.slid)}px`);
    this.view.style.setProperty("--after", `${Math.min(FADE, Math.max(0, hidden))}px`);
    this.view.style.opacity = String(up || this.still ? open : clamp(1 - (time - this.over) / GO));
    this.text.style.transform = `translateX(${this.goneLong - this.slid}px)`;
    for (const { mark, born } of this.words) {
      const grey = shade(time - born);
      mark.style.color = `rgb(${grey}, ${grey}, ${grey})`;
      mark.style.opacity = String(this.still ? 1 : clamp((time - born) / COME));
    }
    return { width, inset: INSET * open };
  }

  /** Writes the words out. The mark that ends them is a guess until the speaker pauses, so it waits. */
  private write(time: number) {
    const guess = time - this.changed < SETTLE;
    this.words.forEach(({ mark, text }, index) => {
      const last = index === this.words.length - 1;
      const written = last && guess ? text.replace(/[.,?!]+$/, "") : text;
      if (mark.textContent !== written) mark.textContent = written;
    });
  }
}
