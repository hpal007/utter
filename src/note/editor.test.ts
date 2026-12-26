import { describe, expect, it } from "vitest";
import { type Edit, indent, newline, outdent, replacement } from "./editor";

/** Runs `key` on `marked`, where one `|` is the cursor and two mark a selection, and gives the
 * result marked the same way. */
function press(key: (text: string, start: number, end: number) => Edit | null, marked: string): string | null {
  const start = marked.indexOf("|");
  const last = marked.lastIndexOf("|");
  const text = marked.replaceAll("|", "");
  const edit = key(text, start, last === start ? start : last - 1);
  if (!edit) return null;
  const { text: out, start: from, end: to } = edit;
  return from === to ? out.slice(0, from) + "|" + out.slice(from) : out.slice(0, from) + "|" + out.slice(from, to) + "|" + out.slice(to);
}

describe("indent", () => {
  it("indents a plain line by two spaces at its start, wherever the cursor is", () => {
    expect(press(indent, "some te|xt")).toBe("  some te|xt");
  });

  it("lines a bullet up under the words of the item above", () => {
    expect(press(indent, "- a\n- b|")).toBe("- a\n  - b|");
  });

  it("indents each line of a selection, leaving a line the selection ends at the start of", () => {
    expect(press(indent, "- a\n|- b\n- c\n|- d")).toBe("- a\n|  - b\n  - c\n|- d");
  });

  it("nests a numbered item under the one above, starting its list at 1 and renumbering the rest", () => {
    expect(press(indent, "1. a\n2. b|\n3. c")).toBe("1. a\n   1. b|\n2. c");
  });
});

describe("outdent", () => {
  it("moves a line back to its parent's indent", () => {
    expect(press(outdent, "- a\n  - b|")).toBe("- a\n- b|");
  });

  it("leaves a line with no indent", () => {
    expect(press(outdent, "- |a")).toBe("- |a");
  });

  it("takes a nested numbered item back into the outer list, both lists renumbered", () => {
    expect(press(outdent, "1. a\n   1. x\n   2. y|\n   3. z\n2. b")).toBe("1. a\n   1. x\n2. y|\n   1. z\n3. b");
  });

  it("outdents each line of a selection", () => {
    expect(press(outdent, "- a\n  |- b\n  - c|")).toBe("- a\n|- b\n- c|");
  });
});

describe("newline", () => {
  it("continues a bullet with its marker and indent", () => {
    expect(press(newline, "- a\n  * b|")).toBe("- a\n  * b\n  * |");
  });

  it("continues a numbered item one up and renumbers the items below", () => {
    expect(press(newline, "1. a|\n2. b\n3. c")).toBe("1. a\n2. |\n3. b\n4. c");
  });

  it("ends the list on an empty item, taking the marker off", () => {
    expect(press(newline, "- a\n  - |")).toBe("- a\n|");
  });

  it("splits a line mid-way into a new item", () => {
    expect(press(newline, "1. buy milk| and eggs\n2. call")).toBe("1. buy milk\n2. |and eggs\n3. call");
  });

  it("renumbers past 9 with the cursor kept after the marker", () => {
    expect(press(newline, "8. a\n9. b|\n10. c")).toBe("8. a\n9. b\n10. |\n11. c");
  });

  it("is left to the field off a list item or before the marker's end", () => {
    expect(press(newline, "plain|")).toBeNull();
    expect(press(newline, "|- a")).toBeNull();
  });
});

describe("replacement", () => {
  it("is the one stretch that changed", () => {
    expect(replacement("1. a\n2. b", "1. a\n2. \n3. b")).toEqual({ from: 8, to: 8, insert: "\n3. " });
  });
});
