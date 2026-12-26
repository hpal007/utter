/**
 * The clock of the meeting recording now, kept from what the app says as one starts and stops, so
 * it runs whatever page is shown.
 */
import { timestamp } from "./meetings";

export class RecordingClock {
  /** When the recording started, by this computer's clock; null while none records. */
  private since: number | null = null;

  /** The app said at `now` that a meeting has recorded for `seconds`, or null for none. */
  told(seconds: number | null, now: number) {
    this.since = seconds === null ? null : now - seconds * 1000;
  }

  /** The Meetings tab's mark at `now`: the time recorded so far, or null while none records. */
  badge(now: number): string | null {
    return this.since === null ? null : `● ${timestamp((now - this.since) / 1000)}`;
  }
}
