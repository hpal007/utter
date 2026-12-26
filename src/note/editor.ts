/**
 * The note pop-up's editor keys as plain-text edits, with no DOM: Tab and Shift-Tab indent and
 * outdent the lines under the cursor, Enter on a list item starts the next one, and numbered
 * items are renumbered after each. The note stays plain text: a list item is a line starting
 * with spaces, then `-`, `*` or a number and a dot, then a space.
 */

/** The text after a key, and the selection in it. */
export interface Edit {
  text: string;
  start: number;
  end: number;
}

/** What to replace in the field to turn one text into another: `from`..`to` by `insert`. */
export interface Replacement {
  from: number;
  to: number;
  insert: string;
}

/** A place in the text by its line and column. */
interface Caret {
  line: number;
  col: number;
}

/** A list item's start: its indent, its marker (`-`, `*`, `12.`), and the spaces after it. */
interface Item {
  indent: number;
  marker: string;
  number: number | null;
  gap: string;
  /** Where the item's words start. */
  end: number;
}

const ITEM = /^( *)([-*]|(\d{1,9})\.)( +)/;
/** How far Tab moves a line with no list item above it to line up with. */
const INDENT = 2;

/** Tab: each line under the selection (one line for a cursor) indented to line up under the
 * words of the list item above it at its indent, else by two spaces. */
export function indent(text: string, start: number, end: number): Edit {
  const { lines, carets } = split(text, start, end);
  const rows = selected(carets);
  for (const row of rows) {
    if (rows.length > 1 && blank(lines[row])) continue;
    shift(lines, carets, row, indentOf(lines[row]) + step(lines, row), rows.length > 1);
  }
  renumber(lines, carets, rows);
  return join(lines, carets);
}

/** Shift-Tab: each line under the selection moved back to its parent's indent (the nearest line
 * above with less indent), else by two spaces. A line with no indent stays. */
export function outdent(text: string, start: number, end: number): Edit {
  const { lines, carets } = split(text, start, end);
  const rows = selected(carets);
  const targets = rows.map((row) => parentIndent(lines, row));
  rows.forEach((row, at) => shift(lines, carets, row, targets[at], rows.length > 1));
  renumber(lines, carets, rows);
  return join(lines, carets);
}

/** Enter on a list item, after its marker: the line split there and the rest made the next item
 * at the same indent (`-` and `*` kept, a number one up, the numbers below renumbered). On an
 * empty item the marker is taken off and the list ends. `null` off a list item, or before its
 * marker's end: Enter does what it always does. */
export function newline(text: string, start: number, end: number): Edit | null {
  const lines = (text.slice(0, start) + text.slice(end)).split("\n");
  const caret = caretAt(lines, start);
  const line = lines[caret.line];
  const it = item(line);
  if (!it || caret.col < it.end) return null;
  if (blank(line.slice(it.end))) {
    lines[caret.line] = "";
    const carets = [
      { line: caret.line, col: 0 },
      { line: caret.line, col: 0 },
    ];
    renumber(lines, carets, [caret.line]);
    return join(lines, carets);
  }
  const before = line.slice(0, caret.col);
  const head = before.length > it.end ? before.replace(/ +$/, "") : before;
  const lead = " ".repeat(it.indent) + (it.number === null ? it.marker : `${it.number + 1}.`) + it.gap;
  lines.splice(caret.line, 1, head, lead + line.slice(caret.col).replace(/^ +/, ""));
  const carets = [
    { line: caret.line + 1, col: lead.length },
    { line: caret.line + 1, col: lead.length },
  ];
  renumber(lines, carets, [caret.line, caret.line + 1]);
  return join(lines, carets);
}

/** The one stretch that differs between `before` and `after`, so the field replaces only that. */
export function replacement(before: string, after: string): Replacement {
  let from = 0;
  while (from < before.length && from < after.length && before[from] === after[from]) from++;
  let tail = 0;
  while (tail < before.length - from && tail < after.length - from && before[before.length - 1 - tail] === after[after.length - 1 - tail]) tail++;
  return { from, to: before.length - tail, insert: after.slice(from, after.length - tail) };
}

function item(line: string): Item | null {
  const found = ITEM.exec(line);
  if (!found) return null;
  return { indent: found[1].length, marker: found[2], number: found[3] === undefined ? null : Number(found[3]), gap: found[4], end: found[0].length };
}

function indentOf(line: string): number {
  return line.length - line.replace(/^ +/, "").length;
}

function blank(line: string): boolean {
  return line.trim() === "";
}

/** How far Tab moves `row`: as wide as the marker of the list item above at its indent, so it
 * lines up under that item's words; two spaces with none. */
function step(lines: string[], row: number): number {
  const at = indentOf(lines[row]);
  for (let above = row - 1; above >= 0 && !blank(lines[above]); above--) {
    const indent = indentOf(lines[above]);
    if (indent < at) break;
    if (indent === at) {
      const it = item(lines[above]);
      return it ? it.end - it.indent : INDENT;
    }
  }
  return INDENT;
}

/** The indent Shift-Tab moves `row` to: its parent's, the nearest line above with less. */
function parentIndent(lines: string[], row: number): number {
  const at = indentOf(lines[row]);
  if (at === 0) return 0;
  for (let above = row - 1; above >= 0 && !blank(lines[above]); above--) {
    const indent = indentOf(lines[above]);
    if (indent < at) return indent;
  }
  return Math.max(0, at - INDENT);
}

/** The lines under the selection; one ending at a line's start leaves that line out. */
function selected([start, end]: Caret[]): number[] {
  const last = end.line > start.line && end.col === 0 ? end.line - 1 : end.line;
  const rows: number[] = [];
  for (let row = start.line; row <= last; row++) rows.push(row);
  return rows;
}

/** Gives `row` an indent of `to` spaces, carets on it moving with its words; with `whole`, a
 * caret at the line's start stays there, so whole lines stay selected. */
function shift(lines: string[], carets: Caret[], row: number, to: number, whole: boolean) {
  const from = indentOf(lines[row]);
  if (from === to) return;
  lines[row] = " ".repeat(to) + lines[row].slice(from);
  for (const caret of carets) {
    if (caret.line !== row || (whole && caret.col === 0)) continue;
    caret.col = caret.col >= from ? caret.col + to - from : Math.min(caret.col, to);
  }
}

/** Renumbers the numbered lists in the paragraphs (runs of lines without a blank one) that hold
 * `rows` or touch them. */
function renumber(lines: string[], carets: Caret[], rows: number[]) {
  const done = new Set<number>();
  for (const row of rows) {
    for (const near of [row - 1, row, row + 1]) {
      if (near < 0 || near >= lines.length || blank(lines[near])) continue;
      let top = near;
      while (top > 0 && !blank(lines[top - 1])) top--;
      if (done.has(top)) continue;
      done.add(top);
      let bottom = near;
      while (bottom < lines.length - 1 && !blank(lines[bottom + 1])) bottom++;
      renumberParagraph(lines, carets, top, bottom);
    }
  }
}

/** Numbers each numbered list in lines `top`..`bottom` one up from its first item: a list nested
 * under a less indented line starts at 1, one that is not keeps its first number. A list goes on
 * past its items' more indented lines and ends at a line indented less, or at a line at its
 * indent that is not a numbered item. */
function renumberParagraph(lines: string[], carets: Caret[], top: number, bottom: number) {
  const lists: { indent: number; next: number }[] = [];
  for (let row = top; row <= bottom; row++) {
    const at = indentOf(lines[row]);
    const it = item(lines[row]);
    const numbered = it !== null && it.number !== null;
    while (lists.length > 0 && (lists[lists.length - 1].indent > at || (lists[lists.length - 1].indent === at && !numbered))) lists.pop();
    if (!it || it.number === null) continue;
    let list = lists[lists.length - 1];
    if (!list || list.indent !== at) {
      const nested = row > top && indentOf(lines[row - 1]) < at;
      list = { indent: at, next: nested ? 1 : it.number };
      lists.push(list);
    }
    number(lines, carets, row, it, list.next);
    list.next++;
  }
}

/** Writes `to` as `row`'s number, carets after it moving with its words. */
function number(lines: string[], carets: Caret[], row: number, it: Item, to: number) {
  if (it.number === to) return;
  const was = it.marker.length - 1;
  const now = String(to);
  lines[row] = lines[row].slice(0, it.indent) + now + lines[row].slice(it.indent + was);
  for (const caret of carets) {
    if (caret.line !== row || caret.col <= it.indent) continue;
    caret.col = caret.col >= it.indent + was ? caret.col + now.length - was : Math.min(caret.col, it.indent + now.length);
  }
}

function split(text: string, start: number, end: number): { lines: string[]; carets: Caret[] } {
  const lines = text.split("\n");
  return { lines, carets: [caretAt(lines, start), caretAt(lines, end)] };
}

function caretAt(lines: string[], offset: number): Caret {
  let line = 0;
  let col = offset;
  while (line < lines.length - 1 && col > lines[line].length) {
    col -= lines[line].length + 1;
    line++;
  }
  return { line, col };
}

function join(lines: string[], [start, end]: Caret[]): Edit {
  const offset = (caret: Caret) => lines.slice(0, caret.line).reduce((sum, line) => sum + line.length + 1, 0) + caret.col;
  return { text: lines.join("\n"), start: offset(start), end: offset(end) };
}
