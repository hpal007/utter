/** What every page of the window is to the tab bar and the keys sheet. */

/** A key and what it does, as the keys sheet lists it. */
export type Key = [key: string, what: string];

/** One page under the tab bar. */
export interface Page {
  /** Its name on the tab bar and over its keys. */
  readonly title: string;
  readonly root: HTMLElement;
  /** Settles once what the page shows is read, the first time only: until then the page before
   * it stays, so it never says it is empty when it is not. */
  firstRead?(): Promise<unknown> | null;
  /** Shown now, the first time or again. */
  shown(): void;
  /** Another page shown in its place. */
  hidden(): void;
  /** The window came forward: ask Utter again. */
  focused(): void;
  /** A key pressed while it is shown and no field has it; whether the page used it. */
  key(event: KeyboardEvent): boolean;
  /** Its keys, for the keys sheet. */
  readonly keys: Key[];
  /** What its tab shows beside the name: the meeting's clock while it records. */
  badge?(): string | null;
  /** The path after the tabs in the top bar, kept up to date by the page: a write-up's folder.
   * Pages with none leave the top bar empty; their header names them. */
  readonly crumb?: HTMLElement;
}
