/** A voice's loudness as the circle's bars show it. */

/** How long the voice is scaled over: between the quietest and loudest of its last 1.5 s, at
 * least `LEAST_SPAN` apart, so speech fills the wave whatever the voice and the room. */
const SCALED_OVER_MS = 1500;
const LEAST_SPAN = 0.3;
/** The share of that span a room's own noise moves in, which moves nothing. */
const NOISE = 0.15;

/** A voice's level, 0 to 1, as the wave shows it. */
export class Voice {
  private heard: { at: number; level: number }[] = [];
  level = 0;

  take(raw: number, now: number) {
    const level = Math.min(Math.max(raw, 0), 1);
    this.heard = this.heard.filter((one) => now - one.at < SCALED_OVER_MS);
    this.heard.push({ at: now, level });
    const low = Math.min(...this.heard.map((one) => one.level));
    const high = Math.max(...this.heard.map((one) => one.level));
    const share = (level - low) / Math.max(high - low, LEAST_SPAN);
    this.level = Math.max(0, (share - NOISE) / (1 - NOISE));
  }

  forget() {
    this.heard = [];
    this.level = 0;
  }
}
