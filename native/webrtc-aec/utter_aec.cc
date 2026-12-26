#include "utter_aec.h"

#include <cstring>
#include <memory>
#include <new>

#include "api/audio/audio_processing.h"
#include "api/audio/echo_canceller3_config.h"
#include "api/audio/echo_control.h"
#include "api/scoped_refptr.h"
#include "modules/audio_processing/aec3/echo_canceller3.h"

namespace {

// AEC3 starts trusting its linear filter's echo estimate after 0.4 s of far-side audio, before
// the filter has converged; for a few blocks the estimate is too low and echo comes through in
// bursts that read as words. Until the far side has had 5 s of audio and then a 0.5 s
// pause, the mic is cleaned by a second AEC3 with the linear filter off, which only suppresses;
// the first AEC3 is given every frame meanwhile and cleans the mic from that pause on.
constexpr int kHandOverActiveFrames = 500;
constexpr int kHandOverQuietFrames = 50;
// A far-side frame has audio above -50 dBFS (mean square on 0..1).
constexpr double kActivePower = 1e-5;

class SuppressorOnly : public webrtc::EchoControlFactory {
  public:
    std::unique_ptr<webrtc::EchoControl> Create(int sample_rate_hz, int num_render_channels,
                                                int num_capture_channels) override {
        webrtc::EchoCanceller3Config config;
        config.filter.use_linear_filter = false;
        // What AudioProcessing gives its own AEC3 besides the config.
        return std::make_unique<webrtc::EchoCanceller3>(
            config, webrtc::EchoCanceller3::CreateDefaultMultichannelConfig(), sample_rate_hz,
            num_render_channels, num_capture_channels);
    }
};

webrtc::AudioProcessing::Config Config() {
    webrtc::AudioProcessing::Config config;
    config.echo_canceller.enabled = true;
    config.echo_canceller.mobile_mode = false;
    config.high_pass_filter.enabled = true;
    config.noise_suppression.enabled = false;
    config.gain_controller1.enabled = false;
    config.gain_controller2.enabled = false;
    return config;
}

bool Active(const int16_t *frame, size_t samples) {
    double sum = 0;
    for (size_t i = 0; i < samples; i++) sum += double(frame[i]) * frame[i];
    return sum / samples / (32768.0 * 32768.0) > kActivePower;
}

}  // namespace

struct UtterAEC {
    webrtc::scoped_refptr<webrtc::AudioProcessing> apm;
    // The suppressor-only AEC3 that cleans the mic until the hand-over; null after it.
    webrtc::scoped_refptr<webrtc::AudioProcessing> early;
    webrtc::StreamConfig stream;
    // Whether the far-side frame given since the last mic frame had audio.
    bool far_active = false;
    int active_frames = 0;
    int quiet_frames = 0;
    long long captured_frames = 0;
    long long handed_over_frame = -1;
};

extern "C" UtterAEC *utter_aec_create(int sample_rate) {
    auto apm = webrtc::AudioProcessingBuilder().Create();
    if (!apm) return nullptr;
    apm->ApplyConfig(Config());
    // `early` cleans the mic until `apm` has converged, so its start-up does not let echo through.
    auto early = webrtc::AudioProcessingBuilder()
                     .SetEchoControlFactory(std::make_unique<SuppressorOnly>())
                     .Create();
    if (early) early->ApplyConfig(Config());
    auto *aec = new (std::nothrow) UtterAEC{apm, early, webrtc::StreamConfig(sample_rate, 1)};
    return aec;
}

extern "C" void utter_aec_destroy(UtterAEC *aec) { delete aec; }

extern "C" int utter_aec_frame_samples(const UtterAEC *aec) {
    return static_cast<int>(aec->stream.num_frames());
}

extern "C" int utter_aec_analyze_render(UtterAEC *aec, const int16_t *frame) {
    // The reverse stream's output is unused, but the int16 call writes one.
    int16_t scratch[480];
    if (aec->stream.num_frames() > sizeof(scratch) / sizeof(scratch[0])) return -1;
    aec->far_active = Active(frame, aec->stream.num_frames());
    if (aec->early) {
        int status = aec->early->ProcessReverseStream(frame, aec->stream, aec->stream, scratch);
        if (status != 0) return status;
    }
    return aec->apm->ProcessReverseStream(frame, aec->stream, aec->stream, scratch);
}

extern "C" int utter_aec_process_capture(UtterAEC *aec, int16_t *frame) {
    const size_t samples = aec->stream.num_frames();
    int16_t early[480];
    if (samples > sizeof(early) / sizeof(early[0])) return -1;
    aec->captured_frames++;
    if (!aec->early) return aec->apm->ProcessStream(frame, aec->stream, aec->stream, frame);

    std::memcpy(early, frame, samples * sizeof(int16_t));
    int status = aec->apm->ProcessStream(frame, aec->stream, aec->stream, frame);
    int early_status = aec->early->ProcessStream(early, aec->stream, aec->stream, early);
    if (aec->far_active) {
        aec->active_frames++;
        aec->quiet_frames = 0;
    } else {
        aec->quiet_frames++;
    }
    aec->far_active = false;
    if (aec->active_frames >= kHandOverActiveFrames && aec->quiet_frames >= kHandOverQuietFrames) {
        // Across this one frame, from the suppressor-only output to the main one.
        for (size_t i = 0; i < samples; i++) {
            frame[i] = static_cast<int16_t>(
                (int32_t(early[i]) * int32_t(samples - i) + int32_t(frame[i]) * int32_t(i)) /
                int32_t(samples));
        }
        aec->early = nullptr;
        aec->handed_over_frame = aec->captured_frames;
    } else {
        std::memcpy(frame, early, samples * sizeof(int16_t));
    }
    return status != 0 ? status : early_status;
}

extern "C" int utter_aec_stats(UtterAEC *aec, UtterAECStats *out) {
    const webrtc::AudioProcessingStats stats = aec->apm->GetStatistics();
    *out = UtterAECStats{};
    if (stats.delay_ms) {
        out->has_delay_ms = 1;
        out->delay_ms = *stats.delay_ms;
    }
    if (stats.delay_median_ms) {
        out->has_delay_median_ms = 1;
        out->delay_median_ms = *stats.delay_median_ms;
    }
    if (stats.echo_return_loss) {
        out->has_erl = 1;
        out->erl = *stats.echo_return_loss;
    }
    if (stats.echo_return_loss_enhancement) {
        out->has_erle = 1;
        out->erle = *stats.echo_return_loss_enhancement;
    }
    if (stats.divergent_filter_fraction) {
        out->has_divergent_filter_fraction = 1;
        out->divergent_filter_fraction = *stats.divergent_filter_fraction;
    }
    if (aec->handed_over_frame >= 0) {
        out->has_handed_over_s = 1;
        out->handed_over_s = aec->handed_over_frame * double(aec->stream.num_frames()) /
                             aec->stream.sample_rate_hz();
    }
    return 0;
}
