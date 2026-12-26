/** Where the keys go while a menu or dialog is over the page, and after it closes. */

/** Remembers the control that has the keys now; what it gives back returns them to it, when it is
 * still on the page, once a menu or dialog over the page closes. */
export function focusBack(): () => void {
  const before = document.activeElement;
  return () => {
    if (before instanceof HTMLElement && before !== document.body && before.isConnected) before.focus({ preventScroll: true });
  };
}

/** Keeps Tab on the controls inside `dialog`, round from the last to the first. */
export function keepTab(event: KeyboardEvent, dialog: HTMLElement) {
  if (event.key !== "Tab") return;
  event.preventDefault();
  const stops = [...dialog.querySelectorAll<HTMLElement>("input, textarea, button:not(:disabled)")];
  const at = stops.indexOf(document.activeElement as HTMLElement);
  const next = event.shiftKey ? (at <= 0 ? stops.length - 1 : at - 1) : (at + 1) % stops.length;
  stops[next]?.focus();
}
