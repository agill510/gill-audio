#include "EffectProcessor.h"

namespace gill
{
// Starting points. A preset only names what it changes; everything else is at its default.
std::vector<FactoryPreset> factoryPresetsFor (int kind)
{
    switch (kind)
    {
        case GILL_EQ:
            return {
                { "Flat", {} },
                { "Vocal Air",
                  { { "lowcut_on", 1 }, { "lowcut_freq", 90 }, { "bell1_freq", 300 }, { "bell1_gain", -2.5f }, { "bell1_q", 1.2f },
                    { "bell3_freq", 3500 }, { "bell3_gain", 2 }, { "high_freq", 10000 }, { "high_gain", 3 } } },
                { "Kick Punch",
                  { { "low_freq", 60 }, { "low_gain", 3 }, { "bell1_freq", 350 }, { "bell1_gain", -4 }, { "bell1_q", 1.5f },
                    { "bell3_freq", 4000 }, { "bell3_gain", 3 }, { "bell3_q", 1.4f } } },
                { "Telephone",
                  { { "lowcut_on", 1 }, { "lowcut_freq", 400 }, { "highcut_on", 1 }, { "highcut_freq", 3000 }, { "bell2_freq", 1200 }, { "bell2_gain", 4 } } },
            };

        case GILL_COMPRESSOR:
            return {
                { "Default", {} },
                { "Vocal Leveler", { { "threshold", -24 }, { "ratio", 3 }, { "knee", 8 }, { "attack", 8 }, { "release", 150 }, { "makeup", 4 } } },
                { "Drum Smash", { { "threshold", -30 }, { "ratio", 8 }, { "knee", 2 }, { "attack", 1 }, { "release", 60 }, { "makeup", 8 }, { "mix", 50 } } },
                { "Glue", { { "threshold", -18 }, { "ratio", 2 }, { "knee", 10 }, { "attack", 30 }, { "release", 300 }, { "makeup", 2 } } },
            };

        case GILL_LIMITER:
            return {
                { "Default", {} },
                { "Loud Master", { { "gain", 6 }, { "ceiling", -0.3f }, { "release", 80 } } },
                { "Transparent", { { "gain", 2 }, { "ceiling", -1 }, { "release", 200 } } },
            };

        case GILL_SATURATOR:
            return {
                { "Default", {} },
                { "Warm Tape", { { "type", 0 }, { "drive", 9 }, { "tone", -2 } } },
                { "Tube Glow", { { "type", 1 }, { "drive", 12 }, { "tone", 1 }, { "mix", 70 } } },
                { "Crush", { { "type", 2 }, { "drive", 24 }, { "tone", 3 }, { "output", -6 } } },
            };

        case GILL_DELAY:
            return {
                { "Default", {} },
                { "Slapback", { { "sync", 0 }, { "time", 110 }, { "feedback", 10 }, { "high_cut", 5000 }, { "mix", 25 } } },
                { "Ping-Pong 1/8D", { { "note", 6 }, { "mode", 1 }, { "feedback", 40 }, { "mix", 30 } } },
                { "Dub Echo", { { "note", 9 }, { "feedback", 65 }, { "low_cut", 250 }, { "high_cut", 2500 }, { "mix", 35 } } },
            };

        case GILL_CHORUS:
            return {
                { "Default", {} },
                { "Wide Vocal", { { "voices", 2 }, { "rate", 0.4f }, { "depth", 2.5f }, { "delay", 14 }, { "spread", 100 }, { "mix", 35 } } },
                { "Lush 8", { { "voices", 6 }, { "rate", 0.8f }, { "depth", 4 }, { "delay", 18 }, { "spread", 90 }, { "feedback", 20 } } },
                { "Vibrato", { { "voices", 0 }, { "rate", 5 }, { "depth", 2 }, { "spread", 0 }, { "mix", 100 } } },
            };

        case GILL_REVERB:
            return {
                { "Default", {} },
                { "Vocal Plate", { { "predelay", 30 }, { "size", 45 }, { "decay", 1.6f }, { "damping", 35 }, { "diffusion", 85 }, { "low_cut", 200 }, { "mix", 22 } } },
                { "Big Hall", { { "predelay", 20 }, { "size", 100 }, { "decay", 4.5f }, { "damping", 55 }, { "mix", 30 } } },
                { "Small Room", { { "predelay", 5 }, { "size", 20 }, { "decay", 0.6f }, { "damping", 60 }, { "mix", 20 } } },
            };

        case GILL_TUNE:
            // AG-Tune's starting points.
            return {
                { "Hard Tune", { { "retune", 1 }, { "vibratoDepth", 0 } } },
                { "Melodic Trap", { { "retune", 8 }, { "humanize", 10 }, { "vibratoDepth", 0 } } },
                { "Natural", { { "retune", 40 }, { "humanize", 35 }, { "transition", 120 } } },
                { "Subtle Polish", { { "retune", 90 }, { "humanize", 50 }, { "amount", 75 }, { "transition", 150 } } },
                { "Deep Robot", { { "retune", 1 }, { "formant", -4 }, { "vibratoDepth", 0 } } },
                { "Bright Pop", { { "retune", 15 }, { "humanize", 15 }, { "formant", 1.5f }, { "transition", 60 } } },
                { "Hard Tune Vibrato", { { "retune", 1 } } },
                { "Smooth Glide", { { "retune", 10 }, { "transition", 90 } } },
            };

        case GILL_CONVOLVER:
            return {
                { "Default", {} },
                { "Room Ambience", { { "impulse", 0 }, { "low_cut", 150 }, { "mix", 20 } } },
                { "Plate Shine", { { "impulse", 2 }, { "predelay", 15 }, { "low_cut", 250 }, { "mix", 25 } } },
            };

        default:
            return {};
    }
}
} // namespace gill
