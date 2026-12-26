import type { ConfigSet_Serialize as ConfigSet } from "../bindings";
import { ask } from "./ask";
import { byKey, text } from "./choices";

/** The hold-to-dictate key in effect, by its name ("Right ⌥"), or null when it is off or has no
 * name. */
export async function holdKeyName(): Promise<string | null> {
  const answer = await ask<ConfigSet[]>({ cmd: "config.get" });
  const key = answer.ok ? text(byKey(answer.data).get("shortcuts.hold")) : "";
  return key && key !== "off" ? keyLabel(key) : null;
}

/** A key's name with the Mac's modifier symbols: "Right Option" is "Right ⌥"; no key is "Off",
 * as every setting that is off says it. On Windows the name as it is. */
export function keyLabel(key: string): string {
  if (key === "off") return "Off";
  if (navigator.userAgent.includes("Windows")) return key;
  return key
    .replace(/\bOption\b/g, "⌥")
    .replace(/\bCtrl\b/g, "⌃")
    .replace(/\bCmd\b/g, "⌘")
    .replace(/\bShift\b/g, "⇧");
}
