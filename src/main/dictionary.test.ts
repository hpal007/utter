/** Tests for what the Writing page makes of Utter's answers (`dictionary.ts`). */
import { describe, expect, it } from "vitest";
import type { Word_Serialize as Word } from "../bindings";
import { addedShown, copiedWords, heardShown, MAX_COPIED, snippetPreview, usedShown, wordShown } from "./dictionary";

const word = (more: Partial<Word> = {}): Word => ({
  id: "1",
  word: "Hermes",
  write: null,
  learned: false,
  useCount: 0,
  lastUsedMs: null,
  heardForms: [],
  ...more,
});

describe("a word's row", () => {
  it("shows the word, and what is written instead", () => {
    expect(wordShown(word())).toBe("Hermes");
    expect(wordShown(word({ word: "KYC", write: "know your customer" }))).toBe("KYC → know your customer");
  });

  it("quotes the first way it was heard, or shows a dash", () => {
    const heard = word({ heardForms: [{ form: "Hermez", count: 3 }, { form: "Herm", count: 1 }] });
    expect(heardShown(heard)).toEqual({ first: "“Hermez”", more: heard.heardForms.length - 1 });
    expect(heardShown(word())).toEqual({ first: "", more: 0 });
  });

  it("says how it was added and how often it was used", () => {
    expect(addedShown(word({ learned: true }))).toBe("A fix");
    expect(addedShown(word())).toBe("You");
    expect(usedShown(word({ useCount: 0 }))).toBe("Not yet");
    expect(usedShown(word({ useCount: 1 }))).toBe("1 time");
    expect(usedShown(word({ useCount: 64 }))).toBe("64 times");
  });
});

describe("a snippet's row", () => {
  it("shows a snippet's first line and how many follow", () => {
    expect(snippetPreview("12 Park Lane\nPune\n411001")).toEqual({ first: "12 Park Lane", more: 2 });
    expect(snippetPreview("Thanks")).toEqual({ first: "Thanks", more: 0 });
  });
});

describe("words copied", () => {
  it("adds each new word once, as copied, and leaves out numbers and words already there", () => {
    const found = copiedWords("Utter runs llama.cpp and Zerodha's API, 2026; utter again — Kite-Connect", ["Zerodha's"]);
    expect(found).toEqual({ words: ["Utter", "runs", "llama", "cpp", "and", "API", "again", "Kite-Connect"], more: 0 });
  });

  it("keeps a Hindi word whole, with its vowel signs", () => {
    expect(copiedWords("बिक्री, हिंदी सूची", []).words).toEqual(["बिक्री", "हिंदी", "सूची"]);
  });

  it("adds at most so many at once, and says how many were left out", () => {
    const many = Array.from({ length: MAX_COPIED + 5 }, (_, i) => `word${String.fromCharCode(97 + (i % 26))}${i}`);
    const found = copiedWords(many.join(" "), []);
    expect(found.words).toHaveLength(MAX_COPIED);
    expect(found.more).toBe(5);
  });
});
