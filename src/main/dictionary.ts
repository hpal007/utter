/**
 * What the Writing page makes of Utter's answers: a word's cells, a snippet's first line, the
 * words copied that are new. No DOM, so it is tested.
 */
import type { Word_Serialize as Word } from "../bindings";

/** The most words added from what was copied at once. */
export const MAX_COPIED = 30;

/** A word's cell in the Word column: the word, and what is written instead when set. */
export function wordShown(word: Word): string {
  return word.write ? `${word.word} → ${word.write}` : word.word;
}

/** A word's Utter heard cell: the first way it was heard, in quotes, and how many more; empty
 * when it was never heard otherwise. */
export function heardShown(word: Word): { first: string; more: number } {
  const heard = word.heardForms[0];
  return heard ? { first: `“${heard.form}”`, more: word.heardForms.length - 1 } : { first: "", more: 0 };
}

/** A word's From cell: a fix it was learned from, or you. */
export function addedShown(word: Word): string {
  return word.learned ? "A fix" : "You";
}

/** A word's Used cell: `1 time`, `64 times`, or `Not yet`. */
export function usedShown(word: Word): string {
  if (word.useCount === 0) return "Not yet";
  return `${word.useCount} ${word.useCount === 1 ? "time" : "times"}`;
}

/** A snippet's first line pasted, and how many lines follow. */
export function snippetPreview(payload: string): { first: string; more: number } {
  const lines = payload.split("\n");
  return { first: lines[0] ?? "", more: Math.max(0, lines.length - 1) };
}

/** The words in `copied` not in Words yet, as copied, each once; at most `MAX_COPIED`, with how
 * many more were left out. */
export function copiedWords(copied: string, known: string[]): { words: string[]; more: number } {
  const have = new Set(known.map((word) => word.toLowerCase()));
  const found: string[] = [];
  for (const piece of copied.split(/[^\p{L}\p{M}\p{N}'-]+/u)) {
    const word = piece.replace(/^['-]+|['-]+$/g, "");
    if (!/\p{L}/u.test(word)) continue;
    const lower = word.toLowerCase();
    if (have.has(lower)) continue;
    have.add(lower);
    found.push(word);
  }
  return { words: found.slice(0, MAX_COPIED), more: Math.max(0, found.length - MAX_COPIED) };
}
