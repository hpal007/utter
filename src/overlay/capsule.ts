/**
 * The overlay's sizes, in points: the panel in every state, and where its U's sit in it. The
 * webview draws the panel at these sizes and tells Rust, which tests the pointer against it and
 * keeps the window on screen. The window keeps one fixed size; the panel morphs inside it.
 */

/** The panel's distance from the overlay window's edges it sits against: the shadow's margin,
 * room for the shadow's 26 pt below the panel. It puts the panel 14 pt from the screen's usable
 * edge (the window reaches 14 pt past that edge). `Overlay.css` has it as `--margin`. */
export const MARGIN = 28;

/** A one-line panel's height: a pill, 30 pt tall. */
export const ROW = 30;
/** A one-line panel's corner radius: half its height, so its ends are round. */
export const RADIUS = ROW / 2;
/** The corner radius of a panel taller than a line: a notice whose words wrap. */
export const CARD_RADIUS = 14;
/** A round button: ✕ or ✓. */
export const BUTTON = 24;
/** The gap between the pill's parts. */
const GAP = 6;
/** A pill's padding at an end with U's. */
const PILL_PAD = 10.5;
/** A pill's padding at an end with a round button, so the button sits concentric. */
const BUTTON_PAD = (ROW - BUTTON) / 2;
/** The meeting pill's padding before its U's, the gap after them and the padding after its
 * clock. */
const MEETING_PAD = 11;
const MEETING_GAP = 8;
const MEETING_END = 12;
/** The pill at rest: how long and how thick. */
const REST_LENGTH = 48;
const REST_THICKNESS = 14;
/** The widest panel, a notice. */
export const MAX_WIDTH = 360;
/** The tallest panel: the overlay window holds 114 pt and its shadow's margins. */
export const MAX_HEIGHT = 114;
/** A notice's headline line, 17 pt, and its padding above and below, which centres one line in
 * a 30 pt pill; its padding at each end. */
export const NOTICE_LINE = 17;
export const NOTICE_PAD = (ROW - NOTICE_LINE) / 2;
const NOTICE_END = 14;
/** A notice's room besides its words: its two ends. */
const NOTICE_ROOM = 2 * NOTICE_END;
/** The most of a notice's words the panel shows; past it the end dissolves. */
export const NOTICE_TEXT_MAX = MAX_HEIGHT - 2 * NOTICE_PAD;
/** The room a round button takes at an end: the end's padding, the button and the gap beside it. */
const END_ROOM = BUTTON_PAD + BUTTON + GAP;

export type Size = { width: number; height: number; radius: number };

/** The line of tiny U's, every second one upside down: the same thirteen in every state, of which
 * the middle ones show. */
export const LETTERS = 13;
/** From one U to the next, a U's width and height between the middles of its strokes, and how
 * thick those are: each U is 3 by 4 pt and 1 pt from the next, so on a screen of one pixel a point
 * every stroke fills whole pixels and none blurs. */
export const PITCH = 4;
export const LETTER_WIDTH = 2;
export const LETTER_HEIGHT = 3;
export const STROKE = 1;
/** The U's in a screen's own pixels, `scale` of them to a point: whole ones each, so their strokes
 * stay sharp at 125 and 150 %, which Windows laptops use, as at 100 and 200 %. A stroke between two
 * widths takes the thinner: the thicker one fills the gaps. */
export function letterPixels(scale: number) {
  const pixels = (points: number) => Math.max(1, Math.round(points * scale));
  return {
    pitch: pixels(PITCH),
    width: pixels(LETTER_WIDTH),
    height: pixels(LETTER_HEIGHT),
    stroke: Math.max(1, Math.floor(STROKE * scale)),
  };
}

/** `points` in whole pixels, odd or even as `room` is, so what is centred in `room` pixels starts
 * on a whole one. */
export function centredPixels(points: number, scale: number, room: number): number {
  const odd = Math.round(room) % 2;
  return 2 * Math.round((points * scale - odd) / 2) + odd;
}

/**
 * How the U's are drawn in a state: `at`, their middle's distance from the panel's middle along
 * the pill; how many show, counted from the middle; and how strongly.
 */
export type Letters = { at: number; count: number; alpha: number };

const VOICE = LETTERS;
const MEETING = 7;
const REST = 9;

/** How long a line of `count` U's is. */
export function lettersLength(count: number): number {
  return (count - 1) * PITCH + LETTER_WIDTH + STROKE;
}

/** A panel and its U's. */
export type Drawn = { size: Size; letters: Letters };

/** A panel of words alone: the U's draw in to its middle and fade. */
function words(size: Size): Drawn {
  return { size, letters: { at: 0, count: 5, alpha: 0 } };
}

/** A pill `length` long, lying flat or `standing` up. */
function pill(length: number, standing: boolean): Size {
  const long = Math.ceil(length);
  return standing
    ? { width: ROW, height: long, radius: RADIUS }
    : { width: long, height: ROW, radius: RADIUS };
}

/** A pill of `count` U's, `before` from its start, and `after` more to its end. */
function lettered(count: number, before: number, after: number, standing: boolean): Drawn {
  const length = lettersLength(count);
  // Even, so the panel, centred in its window, starts on a whole point.
  const total = 2 * Math.ceil((before + length + after) / 2);
  return {
    size: pill(total, standing),
    letters: { count, at: before + length / 2 - total / 2, alpha: 1 },
  };
}

/** Nothing going on: a small pill of nine U's in a flat line. */
export function resting(standing = false): Drawn {
  return {
    size: standing
      ? { width: REST_THICKNESS, height: REST_LENGTH, radius: REST_THICKNESS / 2 }
      : { width: REST_LENGTH, height: REST_THICKNESS, radius: REST_THICKNESS / 2 },
    letters: { at: 0, count: REST, alpha: 0.75 },
  };
}

/** The resting pill under the pointer: the key that dictates, in words `textWidth` wide. */
export function hint(textWidth: number): Drawn {
  return words(pill(Math.min(MAX_WIDTH, Math.ceil(textWidth) + NOTICE_ROOM), false));
}

/** The panel while recording: the voice's U's; hands-free, between ✕ at the left end and ✓ at the
 * right. */
export function listening(handsFree = false, standing = false): Drawn {
  const end = handsFree ? END_ROOM : PILL_PAD;
  return lettered(VOICE, end, end, standing);
}

/** The recording meeting's pill: the voices' U's and the clock, `clockWidth` wide; standing, the
 * U's alone. */
export function meeting(clockWidth: number, standing = false): Drawn {
  const after = standing ? MEETING_PAD : MEETING_GAP + clockWidth + MEETING_END;
  return lettered(MEETING, MEETING_PAD, after, standing);
}

/**
 * The panel while the dictation finishes: the voice's pill with a ripple running along its U's, no
 * word; lying flat, the note after them ("Taking longer than usual", `noteWidth` wide) when there
 * is one.
 */
export function transcribing(noteWidth: number | null = null, standing = false): Drawn {
  const note = standing || noteWidth === null ? 0 : GAP + Math.ceil(noteWidth);
  return lettered(VOICE, PILL_PAD, note + PILL_PAD, standing);
}

/** A notice's width for its widest line, `textWidth`: up to the widest panel, past which its
 * words wrap. */
export function noticeWidth(textWidth: number): number {
  return Math.min(MAX_WIDTH, Math.ceil(textWidth) + NOTICE_ROOM);
}

/** How wide a notice's words are laid out in a panel `width` wide. */
export function noticeTextWidth(width: number): number {
  return width - NOTICE_ROOM;
}

/**
 * A notice: the headline, and the detail on a line of its own under it, as wide as the wider of
 * them, `textWidth`; as tall as they come to, `textHeight`, up to the tallest panel. The headline
 * alone is a one-line pill.
 */
export function notice(textWidth: number, textHeight: number): Drawn {
  const shown = Math.min(Math.max(textHeight, NOTICE_LINE), NOTICE_TEXT_MAX);
  const height = shown + 2 * NOTICE_PAD;
  return words({
    width: noticeWidth(textWidth),
    height,
    radius: height > ROW ? CARD_RADIUS : RADIUS,
  });
}

/** A refusal's padding at its two ends, and the gap between its parts. */
const REFUSAL_PAD = 11;
const REFUSAL_GAP = 12;
/** A refusal's button, its words `words` wide. */
export function fixWidth(words: number): number {
  return Math.ceil(words) + 2 * 12;
}

/** How wide a refusal's words are laid out beside a button `button` wide: as wide as the widest of
 * them, `textWidth`, up to the widest panel, past which they wrap. */
export function refusalTextWidth(textWidth: number, button: number): number {
  return Math.min(MAX_WIDTH - 2 * (REFUSAL_PAD + REFUSAL_GAP) - BUTTON - button, Math.ceil(textWidth));
}

/** A meeting's refusal: ✕, its words, laid out `textWidth` wide and come to `textHeight` tall, and
 * a button `button` wide. */
export function refusal(textWidth: number, textHeight: number, button: number): Drawn {
  const width = 2 * (REFUSAL_PAD + REFUSAL_GAP) + BUTTON + refusalTextWidth(textWidth, button) + button;
  const height = Math.min(Math.max(textHeight, NOTICE_LINE), NOTICE_TEXT_MAX) + 2 * NOTICE_PAD;
  return words({ width, height, radius: height > ROW ? CARD_RADIUS : RADIUS });
}

/** A question, a call's offer or a stopped meeting's: ✕ at the left end, words `textWidth`
 * wide, and ✓ at the right end. */
export function question(textWidth: number): Drawn {
  return words(pill(Math.min(MAX_WIDTH, Math.ceil(textWidth) + 2 * END_ROOM), false));
}
