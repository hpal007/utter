/**
 * A meeting's recording played on its write-up: your side's half and the far side's played
 * together (or one alone), a position bar to click or drag, and the time. The two halves are
 * 16 kHz WAV files on one timeline from the recording's start, played as two audio elements
 * held to the same time. The strip is one element kept across the page's redraws, so playing
 * goes on while the write-up is drawn again.
 */
import { convertFileSrc } from "@tauri-apps/api/core";
import type { MeetingAudio_Serialize as MeetingAudio } from "../bindings";
import { ask } from "./ask";
import { segmented } from "./controls";
import { el, fill } from "./el";
import { setTip } from "./tip";
import { nextSide, timestamp, type Side } from "./meetings";

/** How far apart the far side may drift from your side before it is put back, in seconds. */
const DRIFT = 0.08;

/** How far `,` and `.` move, in seconds. */
export const SKIP = 5;

export class MeetingPlayer {
  /** The strip under the header once it has played: the sides, the time and the bar. */
  readonly root = el("div", { class: "player" });
  /** Play, in the write-up's header: gray until a recording is found. */
  readonly button = el("button", { type: "button", class: "btn", "aria-keyshortcuts": "p", disabled: true }, playIcon(), el("span", {}, "Play"));

  private id: string | null = null;
  private halves: MeetingAudio | null = null;
  private problem: string | null = null;
  private mic: HTMLAudioElement | null = null;
  private system: HTMLAudioElement | null = null;
  private side: Side = "both";
  /** The meeting's length as its record says, until the files say theirs. */
  private told = 0;
  private frame = 0;
  /** Counts plays and pauses, so a play that was paused before it began is known. */
  private turn = 0;
  /** Whether it was played or moved, so the strip shows. */
  private started = false;

  private readonly time = el("span", { class: "play-time num" });
  private readonly fillBar = el("i");
  private readonly bar = el("div", { class: "play-bar", role: "slider", tabindex: "0", "aria-label": "Position", "aria-valuemin": "0" }, this.fillBar);

  /** Told the position while it plays or has been moved, to mark the turn being said; `null`
   * before it has. */
  constructor(private readonly moved: (seconds: number | null) => void) {
    this.button.addEventListener("click", () => this.toggle());
    this.bar.addEventListener("pointerdown", (event) => {
      this.bar.setPointerCapture(event.pointerId);
      this.seekTo(event);
    });
    this.bar.addEventListener("pointermove", (event) => {
      if (this.bar.hasPointerCapture(event.pointerId)) this.seekTo(event);
    });
    // ← → move 5 s, Page keys 30 s, Home and End to the ends.
    this.bar.addEventListener("keydown", (event) => {
      const at = this.position();
      const to =
        event.key === "ArrowRight" ? at + 5
        : event.key === "ArrowLeft" ? at - 5
        : event.key === "PageUp" ? at + 30
        : event.key === "PageDown" ? at - 30
        : event.key === "Home" ? 0
        : event.key === "End" ? this.length()
        : null;
      if (to === null) return;
      event.preventDefault();
      event.stopPropagation();
      this.seek(to);
    });
  }

  /** Readies the recording of meeting `id`, `seconds` long by its record; the same one again
   * keeps playing. */
  async load(id: string, seconds: number) {
    this.told = seconds;
    if (this.id === id) return;
    this.unload();
    this.id = id;
    const answer = await ask<MeetingAudio>({ cmd: "meeting.audio", args: { id } });
    if (this.id !== id) return;
    if (!answer.ok) this.problem = answer.error;
    else if (!answer.data.mic && !answer.data.system) this.problem = "Its recording is not kept.";
    else {
      this.halves = answer.data;
      this.mic = this.made(answer.data.mic);
      this.system = this.made(answer.data.system);
      this.hear();
    }
    this.draw();
  }

  /** Stops and lets go of the recording, when the write-up closes. */
  unload() {
    this.pause();
    for (const audio of this.audios()) audio.removeAttribute("src");
    this.id = null;
    this.halves = null;
    this.problem = null;
    this.mic = null;
    this.system = null;
    this.started = false;
    this.button.disabled = true;
    fill(this.root);
  }

  /** Whether a recording was found to play. */
  ready(): boolean {
    return !!this.halves;
  }

  playing(): boolean {
    const lead = this.lead();
    return !!lead && !lead.paused;
  }

  /** Plays from where it is, or pauses it playing. */
  toggle() {
    if (this.playing()) this.pause();
    else void this.play();
    this.show();
  }

  /** Plays from `seconds` into the meeting. */
  playFrom(seconds: number) {
    this.seek(seconds);
    if (!this.playing()) void this.play();
    this.show();
  }

  /** Shows the strip, the first time it plays. */
  private show() {
    if (this.started || !this.halves) return;
    this.started = true;
    this.draw();
  }

  /** Moves by `seconds`, back when negative. */
  skip(seconds: number) {
    this.seek(this.position() + seconds);
  }

  /** Both sides, then yours alone, then theirs alone. */
  cycleSide() {
    if (!this.system || !this.mic) return;
    this.side = nextSide(this.side);
    this.hear();
    this.draw();
  }

  pause() {
    this.turn += 1;
    for (const audio of this.audios()) audio.pause();
    cancelAnimationFrame(this.frame);
    this.drawButton();
  }

  private made(path: string | null): HTMLAudioElement | null {
    if (!path) return null;
    const audio = new Audio(convertFileSrc(path));
    audio.preload = "metadata";
    audio.addEventListener("loadedmetadata", () => this.drawTime());
    audio.addEventListener("ended", () => {
      if (audio === this.lead()) {
        this.pause();
        this.drawTime();
      }
    });
    return audio;
  }

  private audios(): HTMLAudioElement[] {
    return [this.mic, this.system].filter((audio): audio is HTMLAudioElement => !!audio);
  }

  /** The half the others follow: the longer one, as the other may stop short. */
  private lead(): HTMLAudioElement | null {
    const [first, second] = this.audios();
    if (!second) return first ?? null;
    return (second.duration || 0) > (first.duration || 0) ? second : first;
  }

  private length(): number {
    const known = Math.max(0, ...this.audios().map((audio) => (Number.isFinite(audio.duration) ? audio.duration : 0)));
    return known || this.told;
  }

  private position(): number {
    return this.lead()?.currentTime ?? 0;
  }

  /** Mutes the half the side picked leaves out. */
  private hear() {
    if (this.mic) this.mic.muted = this.side === "them";
    if (this.system) this.system.muted = this.side === "you";
  }

  private async play() {
    const lead = this.lead();
    if (!lead) return;
    const turn = ++this.turn;
    if (lead.ended || this.position() >= this.length() - 0.05) this.seek(0);
    try {
      await Promise.all(this.audios().filter((audio) => audio.currentTime < (audio.duration || Infinity)).map((audio) => audio.play()));
    } catch {
      // Paused before it began, which is no failure.
      if (turn !== this.turn) return;
      this.pause();
      this.problem = "The recording did not play. Its file may be missing or damaged.";
      this.draw();
      return;
    }
    if (turn !== this.turn) return;
    if (this.problem) {
      this.problem = null;
      this.draw();
    }
    this.drawButton();
    this.tick();
  }

  private seek(seconds: number) {
    const to = Math.max(0, Math.min(this.length(), seconds));
    for (const audio of this.audios()) audio.currentTime = Math.min(to, audio.duration || to);
    if (this.playing()) this.follow();
    this.drawTime();
  }

  private seekTo(event: PointerEvent) {
    const box = this.bar.getBoundingClientRect();
    if (box.width === 0) return;
    this.seek(((event.clientX - box.left) / box.width) * this.length());
  }

  /** Keeps the other half at the lead's time, starting it again where it has sound left. */
  private follow() {
    const lead = this.lead();
    if (!lead) return;
    for (const audio of this.audios()) {
      if (audio === lead) continue;
      const within = lead.currentTime < (audio.duration || Infinity);
      if (!within) continue;
      if (Math.abs(audio.currentTime - lead.currentTime) > DRIFT) audio.currentTime = lead.currentTime;
      if (audio.paused && !lead.paused) void audio.play().catch(() => undefined);
    }
  }

  private tick() {
    cancelAnimationFrame(this.frame);
    const step = () => {
      if (!this.playing()) return;
      this.follow();
      this.drawTime();
      this.frame = requestAnimationFrame(step);
    };
    this.frame = requestAnimationFrame(step);
  }

  private draw() {
    this.button.disabled = !this.halves;
    setTip(this.button, this.halves ? "" : (this.problem ?? "Finding the recording…"));
    if (!this.id || !this.started) return fill(this.root);
    const sides =
      this.mic && this.system
        ? segmented(
            "Which side to hear",
            [
              { value: "both", shown: "Both" },
              { value: "you", shown: "You" },
              { value: "them", shown: "Them" },
            ],
            this.side,
            (picked) => {
              this.side = picked as Side;
              this.hear();
              this.draw();
            },
          )
        : el("span", { class: "dim sm" }, this.mic ? "Your side only: nothing came from the far side" : "The far side only");
    fill(
      this.root,
      sides,
      this.time,
      this.bar,
      this.problem ? el("span", { class: "problem sm" }, this.problem) : null,
    );
    this.drawButton();
    this.drawTime();
  }

  private drawButton() {
    const playing = this.playing();
    this.button.replaceChildren(playing ? pauseIcon() : playIcon(), el("span", {}, playing ? "Pause" : "Play"));
  }

  private drawTime() {
    const at = this.position();
    const length = this.length();
    this.time.textContent = `${timestamp(at)} / ${timestamp(length)}`;
    this.fillBar.style.width = `${length > 0 ? Math.min(100, (at / length) * 100) : 0}%`;
    this.bar.setAttribute("aria-valuenow", String(Math.round(at)));
    this.bar.setAttribute("aria-valuemax", String(Math.round(length)));
    this.bar.setAttribute("aria-valuetext", `${timestamp(at)} of ${timestamp(length)}`);
    this.moved(this.playing() || at > 0 ? at : null);
  }
}

/** The header's Play and Pause marks. */
function playIcon(): SVGSVGElement {
  return mark("M7 4.5v15l12.5-7.5z");
}

function pauseIcon(): SVGSVGElement {
  return mark("M7 5h3.5v14H7zM13.5 5H17v14h-3.5z");
}

function mark(path: string): SVGSVGElement {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("width", "14");
  svg.setAttribute("height", "14");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("fill", "currentColor");
  svg.setAttribute("aria-hidden", "true");
  const shape = document.createElementNS("http://www.w3.org/2000/svg", "path");
  shape.setAttribute("d", path);
  svg.append(shape);
  return svg;
}
