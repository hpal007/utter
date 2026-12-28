/** The window's bridge to Utter: socket requests sent through the `ask` command. */
import { Channel } from "@tauri-apps/api/core";
import { commands, type Command_Deserialize, type Fix } from "../bindings";

/** A request, as `utter` sends it over the socket (`utter_common::protocol::Command`). */
export type Request = Command_Deserialize;

/** What a request comes back with: its data, read as the asker expects, or why it failed, with what sees to
 * it where one button does. */
export type Answer<T> = { ok: true; data: T } | { ok: false; error: string; fix?: Fix | null };

/**
 * Sends `request` as `utter` would over the socket, answered by the same code, so the window and
 * the terminal never disagree. `T` is the answer's data, `U` a long job's progress (a download's
 * megabytes, the keys held), handed to `onUpdate` as it comes.
 */
export async function ask<T, U = never>(
  request: Request,
  onUpdate?: (update: U) => void,
): Promise<Answer<T>> {
  const updates = new Channel<unknown>((update) => onUpdate?.(update as U));
  try {
    const reply = await commands.ask(request, updates);
    if (reply.ok) return { ok: true, data: reply.data as T };
    return { ok: false, error: reply.error ?? "Utter did not say why.", fix: reply.fix };
  } catch (error) {
    return { ok: false, error: String(error) };
  }
}
