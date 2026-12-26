/**
 * Dictation into Utter's own windows: no paste reaches them (Utter's target check skips itself),
 * so Rust hands the words to the window with the keyboard as the `dictation-text` event, sent to
 * that window alone, and they go in at the cursor of the field that has it, with a space before
 * them when the words before the cursor need one. The page answers whether a field took them;
 * with none, Rust leaves them on the clipboard.
 */
import { commands } from "../bindings";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";

/** Puts each dictation handed to this window, and no other, at the cursor of its focused
 * field. */
export function takeDictation() {
  void getCurrentWebviewWindow().listen<{ id: string; text: string }>("dictation-text", ({ payload }) => {
    void commands.dictationPlaced(payload.id, insertAtCursor(payload.text));
  });
}

/** Inserts `words` at the focused field's cursor, as typing would, and tells the page; returns
 * whether a text field took them. */
export function insertAtCursor(words: string): boolean {
  const field = document.activeElement;
  if (!(field instanceof HTMLTextAreaElement || field instanceof HTMLInputElement)) return false;
  if (field.readOnly || field.disabled) return false;
  // A checkbox or a slider has no cursor.
  const start = field.selectionStart;
  if (start === null) return false;
  const end = field.selectionEnd ?? start;
  const before = field.value.slice(0, start);
  const joined = before === "" || /\s$/.test(before) ? words : ` ${words}`;
  field.setRangeText(joined, start, end, "end");
  field.dispatchEvent(new Event("input", { bubbles: true }));
  return true;
}
