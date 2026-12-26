/**
 * What the note pop-up draws of the day's meetings: a block for each meeting that started on the
 * day shown and has notes, as Rust lists them (`note_meeting_notes`), titled. No DOM, so it is
 * tested.
 */
import type { DayMeetingNotes } from "../bindings";
import { orUntitled } from "../main/meetings";

/** A block for each of `meetings`, in their order, an empty title read as Untitled meeting. */
export function blocks(meetings: DayMeetingNotes[]): DayMeetingNotes[] {
  return meetings.map((meeting) => ({ ...meeting, title: orUntitled(meeting.title) }));
}
