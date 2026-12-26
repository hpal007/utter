/** Onboarding's steps and the way through them, kept apart from the drawing so they are tested. */

export type Step = "welcome" | "microphone" | "accessibility" | "model" | "try" | "meetings" | "done";

/** The steps in order: Windows has no Accessibility to allow and no call prompt, so neither step. */
export function stepsFor(windows: boolean): Step[] {
  return windows
    ? ["welcome", "microphone", "model", "try", "done"]
    : ["welcome", "microphone", "accessibility", "model", "try", "meetings", "done"];
}

/** The step after `from`, passing over the ones already `done`. */
export function nextStep(steps: Step[], from: Step, done: Set<Step>): Step {
  const after = steps.slice(steps.indexOf(from) + 1);
  return after.find((step) => !done.has(step)) ?? "done";
}

/** Where the window opens: Welcome when nothing is done yet, else the first step not done, as
 * when it was closed part way. */
export function firstStep(steps: Step[], done: Set<Step>): Step {
  if (done.size === 0) return "welcome";
  return nextStep(steps, "welcome", done);
}

/** A model on the model step, by what is left to do for it. */
export type ModelState = "missing" | "here" | "waiting" | "downloading" | "ready";

/** What a row knows of its model: on this computer, in use, and its download asked for or
 * running. */
export interface ModelFacts {
  installed: boolean;
  inUse: boolean;
  asked: boolean;
  pulling: boolean;
}

/** Where a model is: one on this computer is ready only once dictation uses it. */
export function modelState({ installed, inUse, asked, pulling }: ModelFacts): ModelState {
  if (pulling) return "downloading";
  if (asked) return "waiting";
  if (installed && inUse) return "ready";
  return installed ? "here" : "missing";
}
