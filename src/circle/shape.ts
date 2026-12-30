/**
 * The circle's numbers, in points, with no DOM: its springs, how far it moves, and its
 * five bars in the screen's own pixels.
 */

/** The circle's own size (`circle.rs` has it as `SIZE`). */
export const SIZE = 48;
/** How far below the screen's edge the circle's top goes, so its shadow is gone too. */
const BELOW = 14;

export const BARS = 5;
const BAR_WIDTH = 3;
const PITCH = 6;
/** A bar with no voice, and how much the loudest voice adds to the middle one. */
const QUIET = 4;
const LOUD = 20;
/** A meeting's bars are shorter and sit this much higher, over its clock. */
export const MEETING_BARS = { size: 0.6, rise: 5 };
/** The bars while the key is held, a grey, and once the recording is locked, white. */
const HELD = 142;
const LOCKED = 255;

/** A number on a spring: where it is and how fast it moves a second. */
export type Sprung = { at: number; speed: number };
export type Spring = { stiffness: number; damping: number };
/** The rise passes its mark by a twentieth and settles in a third of a second; the drop is quicker
 * and never bounces; the bars turn white in about the time of a blink. */
export const RISE: Spring = { stiffness: 330, damping: 25 };
export const DROP: Spring = { stiffness: 420, damping: 41 };
export const LOCK: Spring = { stiffness: 420, damping: 24 };
/** The spring's own step in seconds, short enough to hold at any display rate. */
const STEP = 1 / 240;
/** Nearer than this to its mark and slower than this a second, a spring has settled. */
const SETTLED = 0.001;

/** Moves `one` towards `goal` by `seconds`; whether it still moves. It keeps its speed when the goal
 * changes, so a key let go early turns the circle round with no jump. */
export function spring(one: Sprung, goal: number, { stiffness, damping }: Spring, seconds: number): boolean {
  const steps = Math.max(1, Math.round(seconds / STEP));
  const each = seconds / steps;
  for (let done = 0; done < steps; done += 1) {
    one.speed += ((goal - one.at) * stiffness - one.speed * damping) * each;
    one.at += one.speed * each;
  }
  if (Math.abs(goal - one.at) > SETTLED || Math.abs(one.speed) > SETTLED) return true;
  one.at = goal;
  one.speed = 0;
  return false;
}

/** How far down from its place the circle is: none at `up` 1, past the screen's edge at 0. `base` is
 * its place's distance from that edge. */
export function drop(up: number, base: number): number {
  return (1 - up) * (base + SIZE + BELOW);
}

const clamp = (value: number, most: number) => Math.min(most, Math.max(-most, value));

/** How much the circle narrows, and grows taller, as it moves. */
export function pull(up: Sprung): number {
  return clamp(up.speed * 0.011, 0.1);
}

/** How much the circle swells as it locks. */
export function bump(lock: Sprung): number {
  return clamp(lock.speed * 0.008, 0.06);
}

/** The bars' grey, 0 to 255, `lock` of the way from held to locked. */
export function grey(lock: number): number {
  return Math.round(HELD + (LOCKED - HELD) * Math.min(1, Math.max(0, lock)));
}

/** How tall bar `index` is at `time` seconds for a voice at `level`, 0 to 1: the middle one the
 * tallest, each at its own pace. Half of it stands over the middle line and half hangs under it. */
export function barHeight(index: number, level: number, time: number): number {
  const taper = 1 - Math.abs(index - (BARS - 1) / 2) * 0.24;
  const beat = 0.62 + 0.38 * Math.sin(time * (8 + index * 1.7) + index * 2.1);
  return QUIET + LOUD * level * taper * beat;
}

/** Bar `index`'s left edge and width in a screen's pixels, `scale` of them to a point: whole ones, so
 * the bars stay sharp and evenly apart at 125 and 150 %. */
export function barPixels(index: number, scale: number): { left: number; width: number } {
  const width = Math.round(BAR_WIDTH * scale);
  const middle = Math.round((SIZE * scale - width) / 2);
  return { left: middle + (index - (BARS - 1) / 2) * Math.round(PITCH * scale), width };
}
