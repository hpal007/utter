//! The diarizer's arrival-order speaker cache and FIFO at batch size 1, matching transformers'
//! `Nemotron3DiarizationSpeakerCache` (NeMo's `streaming_update_async`). Every step attends to
//! the cache, the FIFO and the new chunk; the oldest FIFO frames move to the cache, which is
//! compressed to the frames that best represent each speaker once it is full.

/// Encoder frame width.
pub const DIM: usize = 512;
/// Speaker slots.
pub const SLOTS: usize = 8;

/// The cache's geometry and scoring, from the checkpoint's streaming config and the preset.
#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    pub cache_len: usize,
    pub fifo_len: usize,
    pub update_period: usize,
}

const SILENCE_FRAMES: usize = 1;
const PREDICTION_SCORE_THRESHOLD: f32 = 0.25;
const LATEST_FRAMES_BOOST: f32 = 0.05;
const STRONG_BOOST_RATE: f32 = 0.75;
const WEAK_BOOST_RATE: f32 = 1.5;
const MIN_POSITIVE_SCORES_RATE: f32 = 0.5;

/// The cache and FIFO: frames of `DIM`, each cache frame with its `SLOTS` probabilities.
pub struct SpeakerCache {
    geometry: Geometry,
    silence: Vec<f32>,
    embeds: Vec<f32>,
    probs: Vec<f32>,
    fifo: Vec<f32>,
    compressed: bool,
    /// Positive-scoring frames a speaker needs before its weak frames are dropped.
    min_positive_scores: usize,
    /// How many of each speaker's best frames get the strong and the weak boost.
    strong_boost_frames: usize,
    weak_boost_frames: usize,
}

impl SpeakerCache {
    /// An empty cache; `silence` is the checkpoint's learned silence embedding, `DIM` long.
    pub fn new(geometry: Geometry, silence: Vec<f32>) -> Self {
        let budget = (geometry.cache_len / SLOTS - SILENCE_FRAMES) as f32;
        Self {
            geometry,
            silence,
            embeds: Vec::new(),
            probs: Vec::new(),
            fifo: Vec::new(),
            compressed: false,
            min_positive_scores: (budget * MIN_POSITIVE_SCORES_RATE).floor() as usize,
            strong_boost_frames: (budget * STRONG_BOOST_RATE).floor() as usize,
            weak_boost_frames: (budget * WEAK_BOOST_RATE).floor() as usize,
        }
    }

    /// Frames in the cache and FIFO, which come first in a step's input.
    pub fn len(&self) -> usize {
        (self.embeds.len() + self.fifo.len()) / DIM
    }

    /// The cache's frames, then the FIFO's.
    pub fn frames(&self) -> impl Iterator<Item = &f32> {
        self.embeds.iter().chain(&self.fifo)
    }

    /// Takes a step's result: `input` is what it read (`len()` cached frames, the chunk, its look
    /// ahead), `probs` one row of `SLOTS` per input frame. The chunk's `chunk_frames` join the
    /// FIFO; the look-ahead is read again next step.
    pub fn update(&mut self, input: &[f32], probs: &[f32], chunk_frames: usize) {
        let cached = self.embeds.len() / DIM;
        let in_fifo = self.fifo.len() / DIM;
        let chunk_start = cached + in_fifo;
        let mut fifo = std::mem::take(&mut self.fifo);
        fifo.extend_from_slice(&input[chunk_start * DIM..(chunk_start + chunk_frames) * DIM]);
        let fifo_frames = in_fifo + chunk_frames;
        let popped = if fifo_frames > self.geometry.fifo_len {
            self.geometry
                .update_period
                .max(fifo_frames - self.geometry.fifo_len)
                .min(fifo_frames)
        } else {
            0
        };
        if popped > 0 {
            let fifo_probs = &probs[cached * SLOTS..(cached + fifo_frames) * SLOTS];
            // An uncompressed cache holds plain frames whose probabilities this step re-estimates;
            // a compressed one is out of order, so only its stored ones are right.
            let mut cache_probs = if self.compressed {
                std::mem::take(&mut self.probs)
            } else {
                probs[..cached * SLOTS].to_vec()
            };
            cache_probs.extend_from_slice(&fifo_probs[..popped * SLOTS]);
            let mut cache_embeds = std::mem::take(&mut self.embeds);
            cache_embeds.extend_from_slice(&fifo[..popped * DIM]);
            fifo.drain(..popped * DIM);
            if cache_embeds.len() / DIM > self.geometry.cache_len {
                (cache_embeds, cache_probs) = self.compress(&cache_embeds, &cache_probs);
                self.compressed = true;
            }
            self.embeds = cache_embeds;
            self.probs = cache_probs;
        }
        self.fifo = fifo;
    }

    /// Per-frame scores of how well a frame represents each speaker; `-inf` where it does not.
    fn frame_scores(&self, probs: &[f32]) -> Vec<f32> {
        let threshold = PREDICTION_SCORE_THRESHOLD;
        let log_half = 0.5f32.ln();
        let mut scores = vec![0.0f32; probs.len()];
        let mut positive = [0usize; SLOTS];
        for (row, out) in probs
            .as_chunks::<SLOTS>()
            .0
            .iter()
            .zip(scores.as_chunks_mut::<SLOTS>().0)
        {
            let mut complements = [0.0f32; SLOTS];
            for (c, &p) in complements.iter_mut().zip(row) {
                *c = (1.0 - p).max(threshold).ln();
            }
            let sum: f32 = complements.iter().sum();
            for s in 0..SLOTS {
                let p = row[s];
                let mut v = p.max(threshold).ln() - complements[s] + sum - log_half;
                if p <= 0.5 {
                    v = f32::NEG_INFINITY;
                }
                if v > 0.0 {
                    positive[s] += 1;
                }
                out[s] = v;
            }
        }
        for (row, out) in probs
            .as_chunks::<SLOTS>()
            .0
            .iter()
            .zip(scores.as_chunks_mut::<SLOTS>().0)
        {
            for s in 0..SLOTS {
                if out[s] <= 0.0 && row[s] > 0.5 && positive[s] >= self.min_positive_scores {
                    out[s] = f32::NEG_INFINITY;
                }
            }
        }
        scores
    }

    /// Adds `amount` to each speaker's `k` best-scored frames (earlier frames first at a tie).
    fn boost(scores: &mut [f32], frames: usize, k: usize, amount: f32) {
        let mut order: Vec<usize> = (0..frames).collect();
        for s in 0..SLOTS {
            order.sort_by(|&a, &b| {
                scores[b * SLOTS + s]
                    .total_cmp(&scores[a * SLOTS + s])
                    .then(a.cmp(&b))
            });
            for &t in order.iter().take(k) {
                scores[t * SLOTS + s] += amount;
            }
        }
    }

    /// The `cache_len` best frames, grouped by speaker and in their order within a speaker, with
    /// `SILENCE_FRAMES` slots per speaker holding the silence embedding.
    fn compress(&self, embeds: &[f32], probs: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let frames = probs.len() / SLOTS;
        let cache_len = self.geometry.cache_len;
        let log_half = 0.5f32.ln();
        let mut scores = self.frame_scores(probs);
        // Frames past the cache's capacity are the ones just popped from the FIFO.
        for v in &mut scores[cache_len * SLOTS..] {
            *v += LATEST_FRAMES_BOOST;
        }
        Self::boost(
            &mut scores,
            frames,
            self.strong_boost_frames,
            -2.0 * log_half,
        );
        Self::boost(&mut scores, frames, self.weak_boost_frames, -log_half);

        let scored = frames + SILENCE_FRAMES;
        let sentinel = scored * SLOTS;
        // Speaker-major: index `s * scored + t`; the silence rows always win.
        let mut flat: Vec<(usize, f32)> = (0..SLOTS)
            .flat_map(|s| (0..scored).map(move |t| (s, t)))
            .map(|(s, t)| {
                let v = if t < frames {
                    scores[t * SLOTS + s]
                } else {
                    f32::INFINITY
                };
                (s * scored + t, v)
            })
            .collect();
        flat.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let mut picked: Vec<usize> = flat
            .iter()
            .take(cache_len)
            .map(|&(i, v)| if v == f32::NEG_INFINITY { sentinel } else { i })
            .collect();
        picked.sort_unstable();

        let mut out_embeds = Vec::with_capacity(cache_len * DIM);
        let mut out_probs = Vec::with_capacity(cache_len * SLOTS);
        for i in picked {
            let frame = if i == sentinel {
                frames
            } else {
                (i % scored).min(frames)
            };
            if frame == frames {
                out_embeds.extend_from_slice(&self.silence);
                out_probs.extend_from_slice(&[0.0; SLOTS]);
            } else {
                out_embeds.extend_from_slice(&embeds[frame * DIM..(frame + 1) * DIM]);
                out_probs.extend_from_slice(&probs[frame * SLOTS..(frame + 1) * SLOTS]);
            }
        }
        (out_embeds, out_probs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SMALL: Geometry = Geometry {
        cache_len: 16,
        fifo_len: 4,
        update_period: 4,
    };

    /// `n` frames, frame `i` filled with `first + i`.
    fn frames(first: usize, n: usize) -> Vec<f32> {
        (0..n)
            .flat_map(|i| std::iter::repeat_n((first + i) as f32, DIM))
            .collect()
    }

    /// Feeds chunk after chunk of `chunk` frames, each with probabilities from `probs`.
    fn feed(
        cache: &mut SpeakerCache,
        chunks: usize,
        chunk: usize,
        probs: impl Fn(usize) -> [f32; SLOTS],
    ) {
        let mut next = 0;
        for _ in 0..chunks {
            let mut input: Vec<f32> = cache.frames().copied().collect();
            input.extend(frames(next, chunk));
            let rows = input.len() / DIM;
            let p: Vec<f32> = (0..rows).flat_map(&probs).collect();
            cache.update(&input, &p, chunk);
            next += chunk;
        }
    }

    #[test]
    fn the_fifo_fills_before_anything_moves_to_the_cache() {
        let mut cache = SpeakerCache::new(SMALL, vec![-1.0; DIM]);
        feed(&mut cache, 1, 3, |_| [0.0; SLOTS]);
        assert_eq!(cache.len(), 3);
        assert!(cache.embeds.is_empty());
    }

    #[test]
    fn an_overflowing_fifo_moves_its_oldest_frames_to_the_cache() {
        let mut cache = SpeakerCache::new(SMALL, vec![-1.0; DIM]);
        feed(&mut cache, 2, 3, |_| [0.0; SLOTS]);
        // Six frames in a FIFO of four: four (the update period) move, two stay.
        assert_eq!(cache.embeds.len() / DIM, 4);
        assert_eq!(cache.fifo.len() / DIM, 2);
        assert_eq!(cache.embeds[0], 0.0);
        assert_eq!(cache.fifo[0], 4.0);
    }

    #[test]
    fn a_full_cache_keeps_its_size_and_silence_slots() {
        let mut cache = SpeakerCache::new(SMALL, vec![-1.0; DIM]);
        // Speaker 0 talks throughout; nothing else is heard.
        let mut talking = [0.0; SLOTS];
        talking[0] = 0.9;
        feed(&mut cache, 10, 4, |_| talking);
        assert!(cache.compressed);
        assert_eq!(cache.embeds.len() / DIM, SMALL.cache_len);
        // Seven silent speakers' frames are all silence; speaker 0 keeps real frames, in order.
        let firsts: Vec<f32> = cache.embeds.iter().step_by(DIM).copied().collect();
        let real: Vec<f32> = firsts.iter().copied().filter(|&v| v >= 0.0).collect();
        assert!(!real.is_empty());
        assert!(real.windows(2).all(|w| w[0] < w[1]));
        assert!(firsts.iter().filter(|&&v| v < 0.0).count() >= SLOTS - 1);
    }
}
