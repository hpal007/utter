// C surface over WebRTC's audio processing module, echo cancellation only (AEC3), with AEC3's
// statistics. Until the far side has had 5 s of audio and then a 0.5 s pause, a second AEC3 with
// its linear filter off cleans the mic, so AEC3's start-up does not let echo through.
// Rust calls this (crates/utter-engines/src/aec.rs); crates/utter-engines/build.rs compiles it.
#ifndef UTTER_AEC_H
#define UTTER_AEC_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct UtterAEC UtterAEC;

/// AEC3's statistics; each `has_` flag says whether the value beside it is set.
typedef struct UtterAECStats {
    int32_t has_delay_ms;
    int32_t delay_ms;
    int32_t has_delay_median_ms;
    int32_t delay_median_ms;
    int32_t has_erl;
    double erl;
    int32_t has_erle;
    double erle;
    int32_t has_divergent_filter_fraction;
    double divergent_filter_fraction;
    /// Seconds of microphone audio cleaned when the main AEC3 took over.
    int32_t has_handed_over_s;
    double handed_over_s;
} UtterAECStats;

/// A mono canceller at `sample_rate` Hz. Null if the module cannot be built; if only the
/// start-up canceller cannot, the main one cleans the mic from the start.
UtterAEC *utter_aec_create(int sample_rate);
void utter_aec_destroy(UtterAEC *aec);

/// Samples in one 10 ms frame, the only size the two calls below take.
int utter_aec_frame_samples(const UtterAEC *aec);

/// Hands the canceller one frame of what the speakers are playing.
int utter_aec_analyze_render(UtterAEC *aec, const int16_t *frame);

/// Removes the echo from one frame of microphone audio, in place.
int utter_aec_process_capture(UtterAEC *aec, int16_t *frame);

/// Fills `out` with AEC3's statistics now. Returns 0.
int utter_aec_stats(UtterAEC *aec, UtterAECStats *out);

#ifdef __cplusplus
}
#endif

#endif
