/** Tests for the overlay panel's sizes (`capsule.ts`). */
import { describe, expect, it } from "vitest";
import {
  refusalTextWidth,
  refusal,
  fixWidth,
  CARD_RADIUS,
  BUTTON,
  MAX_WIDTH,
  LETTERS,
  LETTER_HEIGHT,
  LETTER_WIDTH,
  PITCH,
  STROKE,
  MARGIN,
  MAX_HEIGHT,
  NOTICE_TEXT_MAX,
  centredPixels,
  hint,
  letterPixels,
  lettersLength,
  listening,
  meeting,
  notice,
  noticeTextWidth,
  noticeWidth,
  question,
  resting,
  transcribing,
  type Drawn,
} from "./capsule";

/** Where the U's start and end along the pill, from its start. */
function lettersIn({ size, letters }: Drawn): [number, number] {
  const middle = Math.max(size.width, size.height) / 2 + letters.at;
  const half = lettersLength(letters.count) / 2;
  return [middle - half, middle + half].map((at) => Math.round(at * 10) / 10) as [number, number];
}

describe("a meeting's refusal", () => {
  it("fits its words between its two buttons", () => {
    const button = fixWidth(50.2);
    expect(button).toBe(75);
    expect(refusal(160.3, 32, button).size).toEqual({ width: 306, height: 45, radius: CARD_RADIUS });
  });

  it("wraps a long reason rather than grow past the widest panel", () => {
    const button = fixWidth(50);
    const { size } = refusal(900, 47, button);
    expect(size.width).toBe(MAX_WIDTH);
    expect(refusalTextWidth(900, button)).toBe(size.width - 46 - BUTTON - button);
  });
});

describe("the overlay's sizes", () => {
  it("rests as a 48 by 14 pill of the middle nine U's, on its end on a side", () => {
    expect(LETTERS).toBe(13);
    expect(resting().letters.count).toBe(9);
    expect(resting().size).toEqual({ width: 48, height: 14, radius: 7 });
    expect(resting(true).size).toEqual({ width: 14, height: 48, radius: 7 });
    expect(lettersIn(resting())).toEqual([6.5, 41.5]);
  });

  it("grows under the pointer to its words, the U's gone", () => {
    expect(hint(120.2).size).toEqual({ width: 121 + 28, height: 30, radius: 15 });
    expect(hint(120).letters.alpha).toBe(0);
  });

  it("is a 72 pt pill with the voice's U's in its middle while a held key records", () => {
    expect(listening().size).toEqual({ width: 72, height: 30, radius: 15 });
    expect(lettersIn(listening())).toEqual([10.5, 61.5]);
  });

  it("puts ✕ and ✓ at the ends of a hands-free recording", () => {
    const end = 3 + 24 + 6;
    expect(listening(true).size).toEqual({ width: 118, height: 30, radius: 15 });
    expect(lettersIn(listening(true))).toEqual([end, end + 51]);
  });

  it("draws a recording meeting's U's and then its clock, growing for the hours", () => {
    expect(meeting(30).size).toEqual({ width: 11 + 27 + 8 + 30 + 12, height: 30, radius: 15 });
    expect(lettersIn(meeting(30))).toEqual([11, 38]);
    expect(meeting(50).size.width).toBe(meeting(30).size.width + 20);
  });

  it("writes in the voice's pill, the note after it lying flat", () => {
    expect(transcribing().size).toEqual(listening().size);
    expect(transcribing(167.6).size.width).toBe(72 + 6 + 168);
  });

  it("stands a dictation's and a meeting's pill up, with no number", () => {
    expect(listening(false, true).size).toEqual({ width: 30, height: 72, radius: 15 });
    expect(listening(true, true).size.height).toBe(118);
    expect(transcribing(167.6, true).size).toEqual({ width: 30, height: 72, radius: 15 });
    expect(meeting(35, true).size).toEqual({ width: 30, height: 50, radius: 15 });
    expect(meeting(50, true).size.height).toBe(50);
  });

  it("fits the window's 114 pt panel at its tallest", () => {
    expect(MAX_HEIGHT).toBe(114);
    expect(notice(600, 500).size.height).toBe(114);
    expect(NOTICE_TEXT_MAX).toBe(101);
  });

  it("draws a headline alone as a one-line pill sized to it, up to 360", () => {
    expect(noticeWidth(14)).toBe(14 + 28);
    expect(noticeWidth(200.4)).toBe(201 + 28);
    expect(noticeWidth(1000)).toBe(360);
    expect(noticeTextWidth(360)).toBe(360 - 28);
    expect(notice(100, 17).size).toEqual({ width: 128, height: 30, radius: 15 });
  });

  it("puts the detail on a line under the headline, with rounder corners", () => {
    expect(notice(200, 17 + 15).size).toEqual({ width: 228, height: 45, radius: 14 });
  });

  it("sizes a question to its words between ✕ and ✓, never past the widest panel", () => {
    const ends = 2 * (3 + 24 + 6);
    expect(question(30).size).toEqual({ width: 30 + ends, height: 30, radius: 15 });
    expect(question(110.2).size).toEqual({ width: 111 + ends, height: 30, radius: 15 });
    expect(question(500).size.width).toBe(360);
  });

  it("sits 14 pt from the screen's edge", () => {
    // The window reaches 14 pt past the usable area's edge.
    expect(MARGIN - 14).toBe(14);
  });
});

describe("the overlay on a screen's own pixels", () => {
  it("draws the U's as before at whole scales", () => {
    for (const scale of [1, 2, 3])
      expect(letterPixels(scale)).toEqual({
        pitch: PITCH * scale,
        width: LETTER_WIDTH * scale,
        height: LETTER_HEIGHT * scale,
        stroke: STROKE * scale,
      });
  });

  it("keeps a gap between the U's at the scales Windows offers", () => {
    for (const scale of [1.25, 1.5, 1.75, 2.25, 2.5]) {
      const { pitch, width, height, stroke } = letterPixels(scale);
      for (const pixels of [pitch, width, height, stroke]) expect(Number.isInteger(pixels)).toBe(true);
      expect(pitch - width - stroke).toBeGreaterThanOrEqual(1);
    }
  });

  it("starts a centred panel on a whole pixel", () => {
    for (const scale of [1.25, 1.5, 1.75])
      for (const points of [48, 73.4, 360]) {
        const room = Math.round(476 * scale);
        const pixels = centredPixels(points, scale, room);
        expect(Number.isInteger((room - pixels) / 2)).toBe(true);
        expect(Math.abs(pixels - points * scale)).toBeLessThanOrEqual(1);
      }
  });
});
