//! Lock-free hand-off from a capture callback to the recorder: mono samples at the device's rate
//! in one ring, and one timestamp per callback cycle in a second ring, written after its samples
//! (see reference/guides/audio.md, "Real-time thread rules").

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use rtrb::{Consumer, Producer, RingBuffer};

/// Timing of one callback cycle.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CycleStamp {
    pub(crate) frames: u32,
    /// Host clock nanoseconds of the first frame; 0 when unknown.
    pub(crate) host_ns: u64,
    /// The device's own sample count at the first frame; negative when unknown.
    pub(crate) sample_time: f64,
}

/// One callback cycle as the recorder reads it.
#[derive(Debug)]
pub(crate) struct Block<'a> {
    /// Mono, -1.0..=1.0, at the capture's rate.
    pub(crate) samples: &'a [f32],
    /// Host seconds of the first sample (`super::host_now`'s clock).
    pub(crate) host: Option<f64>,
    pub(crate) sample_time: Option<f64>,
}

/// The callback's end of the rings. Real-time safe: no allocation, lock or log.
pub(crate) struct BlockWriter {
    samples: Producer<f32>,
    stamps: Producer<CycleStamp>,
    dropped: Arc<AtomicU64>,
}

impl std::fmt::Debug for BlockWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockWriter").finish_non_exhaustive()
    }
}

impl BlockWriter {
    /// Writes `frames` samples from `mono` and then their timestamp, or counts the whole cycle
    /// as dropped when either ring lacks room.
    pub(crate) fn write(&mut self, mono: impl Iterator<Item = f32>, stamp: CycleStamp) {
        let frames = stamp.frames as usize;
        if frames == 0 {
            return;
        }
        if self.samples.slots() < frames || self.stamps.slots() == 0 {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if let Ok(chunk) = self.samples.write_chunk_uninit(frames) {
            let written = chunk.fill_from_iter(mono.chain(std::iter::repeat(0.0)));
            debug_assert_eq!(written, frames);
        }
        let _ = self.stamps.push(stamp);
    }

    /// Whether the reader is gone, meaning the capture was closed.
    #[cfg(test)]
    pub(crate) fn abandoned(&self) -> bool {
        self.samples.is_abandoned()
    }
}

/// The recorder's end of the rings.
pub(crate) struct BlockReader {
    samples: Consumer<f32>,
    stamps: Consumer<CycleStamp>,
    scratch: Vec<f32>,
    dropped: Arc<AtomicU64>,
}

impl std::fmt::Debug for BlockReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockReader").finish_non_exhaustive()
    }
}

impl BlockReader {
    /// Hands every complete cycle to `f`, in order.
    pub(crate) fn drain(&mut self, f: &mut dyn FnMut(Block<'_>)) {
        while let Ok(stamp) = self.stamps.pop() {
            let frames = stamp.frames as usize;
            self.scratch.clear();
            if let Ok(chunk) = self.samples.read_chunk(frames.min(self.samples.slots())) {
                let (a, b) = chunk.as_slices();
                self.scratch.extend_from_slice(a);
                self.scratch.extend_from_slice(b);
                chunk.commit_all();
            }
            f(Block {
                samples: &self.scratch,
                host: (stamp.host_ns > 0).then(|| stamp.host_ns as f64 / 1e9),
                sample_time: (stamp.sample_time >= 0.0).then_some(stamp.sample_time),
            });
        }
    }

    /// Cycles the callback dropped since the last call.
    pub(crate) fn take_dropped(&self) -> u64 {
        self.dropped.swap(0, Ordering::Relaxed)
    }
}

/// A ring pair holding `seconds` of mono audio at `rate`, its pages touched before any callback
/// runs so the callback never page-faults.
pub(crate) fn block_ring(rate: f64, seconds: f64) -> (BlockWriter, BlockReader) {
    let capacity = (rate * seconds).ceil().max(1.0) as usize;
    let (mut producer, mut consumer) = RingBuffer::<f32>::new(capacity);
    super::super::audio::pipeline::prefault(&mut producer, &mut consumer);
    let (stamps_in, stamps_out) = RingBuffer::<CycleStamp>::new(4_096);
    let dropped = Arc::new(AtomicU64::new(0));
    (
        BlockWriter {
            samples: producer,
            stamps: stamps_in,
            dropped: Arc::clone(&dropped),
        },
        BlockReader {
            samples: consumer,
            stamps: stamps_out,
            scratch: Vec::with_capacity(capacity.min(16_384)),
            dropped,
        },
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn cycles_come_out_whole_with_their_stamps() {
        let (mut w, mut r) = block_ring(100.0, 1.0);
        w.write(
            [0.1, 0.2, 0.3].into_iter(),
            CycleStamp {
                frames: 3,
                host_ns: 2_000_000_000,
                sample_time: 512.0,
            },
        );
        w.write(
            [0.4, 0.5].into_iter(),
            CycleStamp {
                frames: 2,
                host_ns: 0,
                sample_time: -1.0,
            },
        );
        let mut seen = Vec::new();
        r.drain(&mut |b| seen.push((b.samples.to_vec(), b.host, b.sample_time)));
        assert_eq!(seen.len(), 2);
        assert_eq!(seen[0], (vec![0.1, 0.2, 0.3], Some(2.0), Some(512.0)));
        assert_eq!(seen[1], (vec![0.4, 0.5], None, None));
    }

    #[test]
    fn a_cycle_that_does_not_fit_is_dropped_whole() {
        let (mut w, mut r) = block_ring(10.0, 1.0);
        let stamp = |frames| CycleStamp {
            frames,
            host_ns: 1,
            sample_time: 0.0,
        };
        w.write(std::iter::repeat(0.5), stamp(8));
        w.write(std::iter::repeat(0.5), stamp(8));
        assert_eq!(r.take_dropped(), 1);
        let mut count = 0;
        r.drain(&mut |b| count += b.samples.len());
        assert_eq!(count, 8);
    }
}
