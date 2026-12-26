/**
 * The overlay's sizes, in points: the panel in every state. The webview draws the panel at these
 * sizes and tells Rust, which tests the pointer against it and keeps the window on screen.
 * The window keeps one fixed size; the panel morphs between sizes inside it.
 */

/** The panel's distance from the overlay window's edges it sits against: the shadow's margin,
 * room for the shadow's 26 pt below the panel. It puts the panel 20 pt from the screen's usable
 * edge (the window reaches 8 pt past that edge). */
export const MARGIN = 28;

/** A one-line panel's height: a sand paper pill, 30 pt tall. */
export const ROW = 30;
/** A one-line panel's corner radius: half its height, so its ends are round. */
export const RADIUS = ROW / 2;
/** The corner radius of a panel taller than a line: a notice whose words wrap. */
export const CARD_RADIUS = 14;
/** The recording's line: two rows of fine square lights, one light's side and the gap between,
 * and how tall it is drawn. */
export const FINE_LIGHT = 1.5;
export const FINE_GAP = 0.5;
export const LINE_ROWS = 2;
export const LINE_HEIGHT = LINE_ROWS * (FINE_LIGHT + FINE_GAP) - FINE_GAP;
/** How wide a line of `columns` fine lights is. */
export function lightsWidth(columns: number): number {
  return columns * (FINE_LIGHT + FINE_GAP) - FINE_GAP;
}
/** The voice's line while a key is held, 26 lights, lit from the middle out as loud as the voice
 * is; and a hands-free recording's, 16 lights, lit from the left as the limit is used. */
export const VOICE_COLUMNS = 26;
export const FILL_COLUMNS = 16;
/** A recording meeting's line, 11 lights: you on the top row, the call on the bottom. */
export const MEETING_COLUMNS = 11;
/** The recording meeting's breathing dot. */
export const MEETING_DOT = 7;
/** The meeting pill's padding after its clock. */
const MEETING_END = 12;
/** A round button: ✕, ✓ or record. */
export const BUTTON = 24;
/** The gap between the pill's parts. */
const GAP = 6;
/** A pill's padding at an end with words or lights. */
const PILL_PAD = 10;
/** A pill's padding at an end with a round button, so the button sits concentric. */
const BUTTON_PAD = (ROW - BUTTON) / 2;
/** The time left beside a held recording's line in its last 30 s, "29s left"; standing, the
 * seconds alone under it, one 12 pt line. */
export const COUNTDOWN_SLOT = 50;
const STANDING_COUNTDOWN = 12;
/** A line of a standing meeting's clock: minutes over seconds, the hours above past an hour. */
export const CLOCK_LINE = 14;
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
/** The room the two round buttons take, one at each end: each end's padding, the button and the
 * gap beside it. */
const ENDS_ROOM = 2 * (BUTTON_PAD + BUTTON + GAP);

export type Size = { width: number; height: number; radius: number };

/**
 * The panel while recording. Held: the voice's line alone, and in the last 30 s the time left
 * beside it. Hands-free: ✕ at the left end, the filling line, then the seconds in the round yes
 * button at the right end, which never changes size.
 */
export function listening(countdown = false, handsFree = false, standing = false): Size {
  if (handsFree) return pill(ENDS_ROOM + lightsWidth(FILL_COLUMNS), standing);
  const left = standing ? STANDING_COUNTDOWN : COUNTDOWN_SLOT;
  return pill(VOICE_LENGTH + (countdown ? GAP + left : 0), standing);
}

/** A pill `length` long, lying flat or `standing` up. */
function pill(length: number, standing: boolean): Size {
  const long = Math.ceil(length);
  return standing
    ? { width: ROW, height: long, radius: RADIUS }
    : { width: long, height: ROW, radius: RADIUS };
}

/** The voice's pill: its line between the ends' padding, 72 pt. */
const VOICE_LENGTH = 2 * PILL_PAD + lightsWidth(VOICE_COLUMNS);

/** The recording meeting's pill: the dot, the two voices' line and the clock, 98 pt with "12:04"
 * lying flat (`clockWidth` wide); standing, the clock's `clockLines` stacked under the line, never
 * shorter than it lies. */
export function meeting(clockWidth: number, standing = false, clockLines = 2): Size {
  const parts = PILL_PAD + MEETING_DOT + GAP + lightsWidth(MEETING_COLUMNS) + GAP;
  const flat = parts + clockWidth + MEETING_END;
  if (!standing) return pill(flat, false);
  return pill(Math.max(parts + clockLines * CLOCK_LINE + PILL_PAD, MEETING_FLAT), true);
}

/** The meeting's pill lying flat with "12:04". */
const MEETING_FLAT = 98;

/**
 * The panel while the dictation finishes: the voice's pill with a light sweeping along its line,
 * no word; lying flat, the note after it ("Taking longer than usual", `noteWidth` wide) when
 * there is one, up to 360.
 */
export function transcribing(noteWidth: number | null = null, standing = false): Size {
  if (standing || noteWidth === null) return pill(VOICE_LENGTH, standing);
  return pill(Math.min(MAX_WIDTH, VOICE_LENGTH + GAP + Math.ceil(noteWidth)), false);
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
export function notice(textWidth: number, textHeight: number): Size {
  const shown = Math.min(Math.max(textHeight, NOTICE_LINE), NOTICE_TEXT_MAX);
  const height = shown + 2 * NOTICE_PAD;
  return {
    width: noticeWidth(textWidth),
    height,
    radius: height > ROW ? CARD_RADIUS : RADIUS,
  };
}

/** A question, a call's offer or a stopped meeting's: ✕ at the left end, words `textWidth`
 * wide, and the dark yes at the right end. */
export function question(textWidth: number): Size {
  const width = Math.min(MAX_WIDTH, Math.ceil(textWidth) + ENDS_ROOM);
  return { width, height: ROW, radius: RADIUS };
}
