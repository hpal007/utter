/**
 * Settings → AI & Models' sheet to add a cleanup model of one's own or edit one added: the `.gguf`
 * file picked with the OS's file picker, read for its size and SHA-256 (`models.inspect`); a
 * name, an optional line, the runtime and prompt from the lists `models.catalog` gives, and an
 * optional drafter file. `models.add` brings the file into the models folder and keeps the
 * model in settings.toml; `models.edit` changes all but the file. Shown over the page, on
 * `document.body`, so a redraw of the page does not take it away.
 */
import { commands, type AddedCleanupModel_Serialize as AddedCleanupModel, type ModelChoice, type ModelFile, type ModelsCatalog_Serialize as ModelsCatalog, type PullProgress } from "../bindings";
import { ask } from "./ask";
import { el, fill, type Child } from "./el";
import { tipMore } from "./tip";
import { confirmDialog } from "./meeting-delete";
import { leave } from "./motion";
import { drafterLeftBehind, drafterLeftLine, sheetWaitsFor, shortHash, size } from "./models";
import "./model-sheet.css";

/** What the sheet opens on: a file just picked to add, or an added model to edit. */
export type SheetFor = { add: string } | { edit: AddedCleanupModel };

/** A file picked, and what reading it found so far. */
interface Picked {
  path: string;
  name: string;
  read: ModelFile | null;
  /** How far it has been read, 0 to 1, while it is. */
  done: number;
  problem: string | null;
}

/** The OS's file picker for one `.gguf` file; its path, or `null` when cancelled. */
export async function pickModelFile(): Promise<string | null> {
  return commands.modelsPickFile();
}

/** The chevron the Settings lists draw. */
const CHEVRON = "M6 9l6 6 6-6";

/** Opens the sheet; `saved` is told once the model is added or changed. */
export function openModelSheet(opened: SheetFor, catalog: ModelsCatalog, saved: () => void) {
  const editing = "edit" in opened ? opened.edit : null;
  let model: Picked = editing
    ? { path: editing.file, name: editing.file, read: { path: editing.file, file: editing.file, size_mb: editing.size_mb, sha256: "" }, done: 1, problem: null }
    : { path: (opened as { add: string }).add, name: baseName((opened as { add: string }).add), read: null, done: 0, problem: null };
  // The drafter: kept by its name in the models folder, or a file picked; `null` for none.
  let drafter: Picked | null = editing?.drafter ? { path: editing.drafter, name: editing.drafter, read: null, done: 1, problem: null } : null;
  let saving = false;

  const name = el("input", { type: "text", class: "sheet-field", "aria-label": "Name", placeholder: "Name shown in Utter", value: editing?.name ?? "", spellcheck: "false" });
  const detail = el("input", { type: "text", class: "sheet-field", "aria-label": "Detail", placeholder: "One line (optional)", value: editing?.detail ?? "", spellcheck: "false" });
  const runtime = choiceList("Runtime", catalog.runtimes, editing?.runtime ?? "", "The engine that loads this kind of file.");
  const prompt = choiceList("Prompt", catalog.prompts, editing?.prompt ?? "", "How Utter asks the model to tidy your words.");
  const fileCell = el("div", { class: "sheet-file" });
  const drafterCell = el("div", { class: "sheet-file" });
  const problem = el("p", { class: "sheet-problem", role: "alert" });
  const waits = el("span", { class: "sheet-waits" });
  const cancel = el("button", { type: "button", class: "btn" }, "Cancel");
  const go = el("button", { type: "button", class: "btn main" }, editing ? "Save" : "Add");
  const dialog = el(
    "div",
    { class: "model-sheet", role: "dialog", "aria-modal": "true", "aria-labelledby": "model-sheet-title" },
    el("h2", { id: "model-sheet-title" }, editing ? "Edit model" : "Add a cleanup model"),
    row("File", fileCell),
    row("Name", name),
    row("Detail", detail),
    row("Runtime", runtime.cell),
    row("Prompt", prompt.cell),
    row("Drafter", drafterCell),
    el(
      "p",
      { class: "sheet-hint" },
      editing
        ? "The file can’t change here. To use another file, add it as a new model."
        : "Utter copies the file into its models folder (on the same disk this is instant and takes no extra space).",
    ),
    problem,
    el("div", { class: "sheet-buttons" }, waits, cancel, go),
  );
  const back = el("div", { class: "sheet-back" }, dialog);

  const draw = () => {
    fill(fileCell, ...fileLines(model, editing ? null : () => void pickAgain()));
    fill(drafterCell, ...drafterLines());
    runtime.about();
    prompt.about();
    const why = saving
      ? editing
        ? "Saving…"
        : "Adding…"
      : model.problem
        ? null
        : sheetWaitsFor({
            name: name.value,
            runtime: runtime.select.value,
            prompt: prompt.select.value,
            fileRead: model.read !== null,
            drafter: drafter ? { reading: drafter.read === null && !isKept(drafter) } : null,
          });
    waits.textContent = why ?? "";
    go.disabled = saving || why !== null || model.problem !== null || drafter?.problem != null;
    cancel.disabled = saving;
  };

  /** The drafter row: none with Choose file…, or the one picked or kept with Remove. */
  const drafterLines = (): HTMLElement[] => {
    const choose = el("button", { type: "button", class: "btn" }, "Choose file…");
    choose.addEventListener("click", () => void pickDrafter());
    if (!drafter) return [el("span", { class: "grow dim" }, "None. Optional: a small model of the same family that makes it faster."), choose];
    const remove = el("button", { type: "button", class: "btn" }, "Remove");
    remove.addEventListener("click", () => {
      drafter = null;
      draw();
    });
    return [...fileLines(drafter, null), remove, choose];
  };

  /** Reads `picked`'s size and hash, drawing its progress, unless another file replaced it. */
  const read = async (picked: Picked) => {
    const answer = await ask<ModelFile, PullProgress>({ cmd: "models.inspect", args: { path: picked.path } }, (progress) => {
      picked.done = progress.total_mb > 0 ? progress.done_mb / progress.total_mb : 0;
      draw();
    });
    if (answer.ok) picked.read = answer.data;
    else picked.problem = answer.error;
    draw();
  };

  const pickAgain = async () => {
    const path = await pickModelFile();
    if (!path) return;
    model = { path, name: baseName(path), read: null, done: 0, problem: null };
    draw();
    await read(model);
  };

  const pickDrafter = async () => {
    const path = await pickModelFile();
    if (!path) return;
    const picked: Picked = { path, name: baseName(path), read: null, done: 0, problem: null };
    drafter = picked;
    draw();
    await read(picked);
  };

  // Focus goes back to what opened the sheet.
  const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const close = () => {
    leave(back, () => back.remove());
    opener?.focus();
  };

  const fields = () => ({
    name: name.value.trim(),
    detail: detail.value.trim(),
    runtime: runtime.select.value,
    prompt: prompt.select.value,
    drafter: drafter ? drafter.path : null,
  });

  /** Save, when it takes off or swaps a drafter file no other model uses: asks first, as
   * Delete does, whether that file goes too. */
  const askAboutDrafter = (edited: AddedCleanupModel, file: string) => {
    const save = (deleteOld: boolean) => async () => {
      const answer = await ask<AddedCleanupModel>({ cmd: "models.edit", args: { id: edited.id, ...fields(), delete_old_drafter: deleteOld } });
      return answer.ok ? { ok: true as const, data: "" } : answer;
    };
    confirmDialog(
      {
        title: "Delete the old drafter’s file?",
        what: drafterLeftLine(file),
        goLabel: "Delete file too",
        run: save(true),
        keep: { label: "Keep file", run: save(false) },
      },
      () => {
        close();
        saved();
      },
    );
  };

  const submit = async () => {
    if (go.disabled) return;
    const leftBehind = editing ? drafterLeftBehind(editing, drafter ? drafter.path : null) : null;
    if (editing && leftBehind) {
      askAboutDrafter(editing, leftBehind);
      return;
    }
    saving = true;
    problem.textContent = "";
    draw();
    const answer = editing
      ? await ask<AddedCleanupModel>({ cmd: "models.edit", args: { id: editing.id, ...fields() } })
      : await ask<AddedCleanupModel>({ cmd: "models.add", args: { path: model.path, ...fields() } });
    saving = false;
    if (answer.ok) {
      close();
      saved();
      return;
    }
    problem.textContent = answer.error;
    draw();
  };

  for (const field of [name, detail]) {
    field.addEventListener("input", draw);
    field.addEventListener("keydown", (event) => {
      if (event.key === "Enter") void submit();
    });
  }
  runtime.select.addEventListener("change", draw);
  prompt.select.addEventListener("change", draw);
  cancel.addEventListener("click", close);
  go.addEventListener("click", () => void submit());
  // A click outside closes the sheet only while nothing is typed in it.
  const fieldsOf = () => [...back.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input, textarea")].map((field) => field.value).join("\u0000");
  const atOpening = fieldsOf();
  const typed = () => fieldsOf() !== atOpening;
  back.addEventListener("mousedown", (event) => {
    if (event.target === back && !saving && !typed()) close();
  });
  back.addEventListener("keydown", (event) => {
    event.stopPropagation();
    if (event.key === "Escape" && !saving) {
      event.preventDefault();
      close();
    } else if (event.key === "Tab") {
      // The keyboard stays in the sheet.
      const stops = [...dialog.querySelectorAll<HTMLElement>("input, select, button:not(:disabled)")];
      const at = stops.indexOf(document.activeElement as HTMLElement);
      event.preventDefault();
      stops[(at + (event.shiftKey ? stops.length - 1 : 1)) % stops.length]?.focus();
    }
  });
  draw();
  document.body.append(back);
  name.focus();
  if (!editing) void read(model);
}

/** A drafter kept from the model being edited: known by name, with nothing to read. */
function isKept(picked: Picked): boolean {
  return picked.read === null && picked.done === 1 && !picked.path.includes("/") && !picked.path.includes("\\");
}

/** A file's name and its second line: its size and short hash, how far it has been read, or
 * why it could not be; then Change… when given. */
function fileLines(picked: Picked, change: (() => void) | null): HTMLElement[] {
  let second: Child[];
  if (picked.problem) second = [picked.problem];
  else if (picked.read?.sha256) second = [`${size(picked.read.size_mb)} · `, el("span", { class: "mono", ...tipMore("The file’s fingerprint: the same file always has the same one.") }, `sha256 ${shortHash(picked.read.sha256)}`)];
  else if (picked.read) second = [size(picked.read.size_mb)];
  else if (isKept(picked)) second = ["In the models folder"];
  else second = [`Reading the file, ${Math.round(picked.done * 100)}%`];
  const lines = el("div", { class: "grow sheet-file-name" }, el("b", {}, picked.name), el("span", { class: picked.problem ? "problem" : "dim" }, ...second));
  if (!change) return [lines];
  const button = el("button", { type: "button", class: "btn" }, "Change…");
  button.addEventListener("click", change);
  return [lines, button];
}

/** A labelled row of the sheet. */
function row(label: string, field: HTMLElement): HTMLElement {
  return el("div", { class: "sheet-row" }, el("span", { class: "sheet-label" }, label), el("div", { class: "sheet-value" }, field));
}

/** A list of `choices` drawn as Settings' lists are, starting on "Choose…" when none is picked,
 * with the picked one's line under it, or `hint` while none is. */
function choiceList(label: string, choices: ModelChoice[], value: string, hint: string): { cell: HTMLElement; select: HTMLSelectElement; about: () => void } {
  const select = el(
    "select",
    { "aria-label": label },
    el("option", { value: "", disabled: true, selected: value === "" }, "Choose…"),
    ...choices.map((choice) => el("option", { value: choice.name, selected: choice.name === value }, choice.label)),
  );
  const line = el("span", { class: "dim sheet-about" });
  const chevron = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  for (const [key, val] of Object.entries({ class: "icon small", viewBox: "0 0 24 24", fill: "none", stroke: "currentColor", "stroke-width": "2", "stroke-linecap": "round", "stroke-linejoin": "round", "aria-hidden": "true" })) {
    chevron.setAttribute(key, val);
  }
  const path = document.createElementNS("http://www.w3.org/2000/svg", "path");
  path.setAttribute("d", CHEVRON);
  chevron.append(path);
  const cell = el("div", { class: "sheet-choice" }, el("span", { class: "picker" }, select, chevron), line);
  const about = () => {
    line.textContent = choices.find((choice) => choice.name === select.value)?.about ?? hint;
  };
  return { cell, select, about };
}

/** The last part of a path. */
function baseName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}
