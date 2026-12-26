/** Tests for the overlay panel's sizes (`capsule.ts`). */
import { describe, expect, it } from "vitest";
import {
  MARGIN,
  MAX_HEIGHT,
  NOTICE_TEXT_MAX,
  lightsWidth,
  listening,
  meeting,
  notice,
  noticeTextWidth,
  noticeWidth,
  question,
  transcribing,
} from "./capsule";

describe("the overlay's sizes", () => {
  it("is a 72 pt pill holding the voice's line of 26 fine lights while a held key records", () => {
    expect(lightsWidth(26)).toBe(51.5);
    expect(listening()).toEqual({ width: 72, height: 30, radius: 15 });
  });

  it("widens for the seconds left in the last 30 s", () => {
    expect(listening(true).width).toBe(Math.ceil(10 + 51.5 + 10 + 6 + 50));
  });

  it("puts ✕, the filling line and the seconds at a hands-free recording's ends, one size throughout", () => {
    const ends = 2 * (3 + 24 + 6);
    expect(listening(false, true)).toEqual({ width: Math.ceil(ends + 31.5), height: 30, radius: 15 });
    expect(listening(true, true).width).toBe(98);
  });

  it("draws a recording meeting at 98 pt with its clock, growing for the hours", () => {
    expect(meeting(35)).toEqual({ width: 98, height: 30, radius: 15 });
    expect(meeting(50).width).toBe(113);
  });

  it("writes in the voice's 72 pt pill with no word, the note after it lying flat", () => {
    expect(transcribing()).toEqual({ width: 72, height: 30, radius: 15 });
    expect(transcribing(167.6)).toEqual({ width: 72 + 6 + 168, height: 30, radius: 15 });
    expect(transcribing(400).width).toBe(360);
  });

  it("stands a dictation's and a meeting's pill up, as long as it lies, the numbers stacked", () => {
    expect(listening(false, false, true)).toEqual({ width: 30, height: 72, radius: 15 });
    expect(listening(true, false, true)).toEqual({ width: 30, height: 72 + 6 + 12, radius: 15 });
    expect(listening(false, true, true)).toEqual({ width: 30, height: 98, radius: 15 });
    expect(transcribing(167.6, true)).toEqual({ width: 30, height: 72, radius: 15 });
    expect(meeting(35, true)).toEqual({ width: 30, height: 98, radius: 15 });
    expect(meeting(50, true, 3)).toEqual({ width: 30, height: 103, radius: 15 });
  });

  it("fits the window's 114 pt panel at its tallest", () => {
    expect(MAX_HEIGHT).toBe(114);
    expect(notice(600, 500).height).toBe(114);
    expect(NOTICE_TEXT_MAX).toBe(101);
  });

  it("draws a headline alone as a one-line pill sized to it, up to 360", () => {
    expect(noticeWidth(14)).toBe(14 + 28);
    expect(noticeWidth(200.4)).toBe(201 + 28);
    expect(noticeWidth(1000)).toBe(360);
    expect(noticeTextWidth(360)).toBe(360 - 28);
    expect(notice(100, 17)).toEqual({ width: 128, height: 30, radius: 15 });
  });

  it("puts the detail on a line under the headline, with rounder corners", () => {
    expect(notice(200, 17 + 15)).toEqual({ width: 228, height: 45, radius: 14 });
  });

  it("sizes a question to ✕ at the left end, its words and the yes at the right end, never past the widest panel", () => {
    const ends = 2 * (3 + 24 + 6);
    expect(question(30)).toEqual({ width: 30 + ends, height: 30, radius: 15 });
    expect(question(110.2)).toEqual({ width: 111 + ends, height: 30, radius: 15 });
    expect(question(500).width).toBe(360);
  });

  it("sits 20 pt from the screen's edge", () => {
    // The window reaches 8 pt past the usable area's edge.
    expect(MARGIN - 8).toBe(20);
  });
});
