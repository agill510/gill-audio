// GillTool: pictures of every plugin window, and a check that a built plugin loads and works.
//
//   GillTool --snapshot <folder> [scale]   each effect's window with a showcase preset and a drum loop
//                                        running through it, as <folder>/Gill-<Name>.png (scale 2 = Retina)
//   GillTool --host <plugin.vst3>          loads the plugin in a minimal host: parameters, latency,
//                                        audio through it, editor

#include "EffectView.h"

#include <juce_audio_formats/juce_audio_formats.h>
#include <juce_audio_processors/juce_audio_processors.h>
#include <cstdio>

namespace
{
using namespace gill;

/** A drum-ish loop at 120 BPM: a kick on every beat, a snare on 2 and 4, hats on the eighths,
    over a quiet held chord, so meters and tails have something to show. */
juce::AudioBuffer<float> drumLoop (double sampleRate, double seconds)
{
    const int frames = (int) (seconds * sampleRate);
    juce::AudioBuffer<float> audio (2, frames);
    juce::Random random (7);
    const double beat = 0.5;

    for (int i = 0; i < frames; ++i)
    {
        const double t = i / sampleRate;
        const double inBeat = std::fmod (t, beat);
        const int beatIndex = (int) (t / beat);
        const double inEighth = std::fmod (t, beat / 2.0);
        float x = 0.0f;

        x += 0.9f * (float) (std::sin (juce::MathConstants<double>::twoPi * (50.0 + 90.0 * std::exp (-inBeat / 0.03)) * inBeat) * std::exp (-inBeat / 0.18));

        if (beatIndex % 2 == 1)
            x += 0.5f * (random.nextFloat() * 2.0f - 1.0f) * (float) std::exp (-inBeat / 0.07);

        x += 0.12f * (random.nextFloat() * 2.0f - 1.0f) * (float) std::exp (-inEighth / 0.015);

        for (double hz : { 220.0, 277.18, 329.63 })
            x += 0.05f * (float) std::sin (juce::MathConstants<double>::twoPi * hz * t);

        audio.setSample (0, i, x);
        audio.setSample (1, i, x * 0.95f);
    }

    return audio;
}

/** The preset each window is shown with. */
/** A sung-like tone for Gill-Tune: G3, 21 cents flat, with a little vibrato. */
juce::AudioBuffer<float> voice (double sampleRate, double seconds)
{
    juce::AudioBuffer<float> buffer (2, (int) (sampleRate * seconds));
    double phase = 0.0;

    for (int i = 0; i < buffer.getNumSamples(); ++i)
    {
        const double t = i / sampleRate;
        const double hz = 196.0 * std::pow (2.0, (-0.21 + 0.08 * std::sin (juce::MathConstants<double>::twoPi * 5.5 * t)) / 12.0);
        phase += juce::MathConstants<double>::twoPi * hz / sampleRate;
        double v = 0.0;

        for (int h = 1; h <= 8; ++h)
            v += std::sin (h * phase) / h;

        for (int c = 0; c < 2; ++c)
            buffer.setSample (c, i, (float) (0.2 * v));
    }

    return buffer;
}

int showcasePreset (int kind)
{
    switch (kind)
    {
        case GILL_EQ: return 1;         // Vocal Air
        case GILL_COMPRESSOR: return 1; // Vocal Leveler
        case GILL_LIMITER: return 1;    // Loud Master
        case GILL_SATURATOR: return 1;  // Warm Tape
        case GILL_DELAY: return 2;      // Ping-Pong 1/8D
        case GILL_CHORUS: return 2;     // Lush 8
        case GILL_REVERB: return 1;     // Vocal Plate
        default: return 0;
    }
}

int snapshot (const juce::File& folder, float scale)
{
    folder.createDirectory();
    const double sampleRate = 48000.0;
    const int block = 512;
    int failures = 0;

    for (int kind = 0; kind < gill_kind_count(); ++kind)
    {
        EffectProcessor processor (kind);
        processor.setPlayConfigDetails (2, 2, sampleRate, block);
        const auto presets = processor.presets.factoryPresets();
        processor.presets.load (presets[(size_t) juce::jmin (showcasePreset (kind), (int) presets.size() - 1)]);
        processor.prepareToPlay (sampleRate, block);

        std::unique_ptr<juce::AudioProcessorEditor> editor (processor.createEditor());
        auto* effectEditor = dynamic_cast<EffectEditor*> (editor.get());

        // Play the loop through it, keeping the displays up to date as the timer would.
        auto loop = kind == GILL_TUNE ? voice (sampleRate, 2.4) : drumLoop (sampleRate, 2.4);
        juce::AudioBuffer<float> buffer (2, block);
        juce::MidiBuffer midi;

        for (int start = 0; start + block <= loop.getNumSamples(); start += block)
        {
            for (int c = 0; c < 2; ++c)
                buffer.copyFrom (c, 0, loop, c, start, block);

            processor.processBlock (buffer, midi);

            if (effectEditor != nullptr && (start / block) % 3 == 0)
                effectEditor->getView().refresh();
        }

        const auto image = editor->createComponentSnapshot (editor->getLocalBounds(), true, scale);
        const auto file = folder.getChildFile (kindName (kind) + ".png");
        file.deleteFile();
        juce::FileOutputStream stream (file);
        juce::PNGImageFormat png;
        const bool ok = stream.openedOk() && png.writeImageToStream (image, stream);
        std::printf ("%s %s (%d x %d)\n", ok ? "Wrote" : "FAILED", file.getFullPathName().toRawUTF8(), image.getWidth(), image.getHeight());
        failures += ok ? 0 : 1;
        editor.reset();
    }

    return failures == 0 ? 0 : 1;
}

int hostCheck (const juce::String& path)
{
    juce::AudioPluginFormatManager formats;
    juce::addDefaultFormatsToManager (formats);
    juce::OwnedArray<juce::PluginDescription> types;
    juce::KnownPluginList list;

    for (auto* format : formats.getFormats())
        list.scanAndAddFile (path, true, types, *format);

    if (types.isEmpty())
    {
        std::printf ("[FAIL] no plugin found in %s\n", path.toRawUTF8());
        return 1;
    }

    juce::String error;
    const double sampleRate = 48000.0;
    auto instance = formats.createPluginInstance (*types[0], sampleRate, 512, error);

    if (instance == nullptr)
    {
        std::printf ("[FAIL] can't load %s: %s\n", path.toRawUTF8(), error.toRawUTF8());
        return 1;
    }

    instance->setPlayConfigDetails (2, 2, sampleRate, 512);
    instance->prepareToPlay (sampleRate, 512);
    auto loop = drumLoop (sampleRate, 1.0);
    juce::AudioBuffer<float> buffer (2, 512);
    juce::MidiBuffer midi;
    float peak = 0.0f;
    bool finite = true;

    for (int start = 0; start + 512 <= loop.getNumSamples(); start += 512)
    {
        for (int c = 0; c < 2; ++c)
            buffer.copyFrom (c, 0, loop, c, start, 512);

        instance->processBlock (buffer, midi);
        peak = juce::jmax (peak, buffer.getMagnitude (0, 512));

        for (int c = 0; c < 2; ++c)
            for (int i = 0; i < 512; ++i)
                finite = finite && std::isfinite (buffer.getSample (c, i));
    }

    std::printf ("[%s] %s by %s: %d parameters, latency %d, output peak %.2f\n", finite && peak > 0.01f ? "PASS" : "FAIL",
                 types[0]->name.toRawUTF8(), types[0]->manufacturerName.toRawUTF8(), instance->getParameters().size(), instance->getLatencySamples(),
                 peak);

    std::unique_ptr<juce::AudioProcessorEditor> editor (instance->createEditorAndMakeActive());
    std::printf ("[%s] editor %s\n", editor != nullptr ? "PASS" : "FAIL",
                 editor != nullptr ? (juce::String (editor->getWidth()) + " x " + juce::String (editor->getHeight())).toRawUTF8() : "missing");
    editor.reset();
    instance->releaseResources();
    return finite && peak > 0.01f && editor == nullptr ? 1 : 0;
}
} // namespace

int main (int argc, char* argv[])
{
    juce::ScopedJuceInitialiser_GUI juce;
    juce::StringArray args;

    for (int i = 0; i < argc; ++i)
        args.add (juce::String::fromUTF8 (argv[i]));

    if (args[1] == "--snapshot" && args.size() >= 3)
        return snapshot (juce::File (args[2]), args.size() > 3 ? args[3].getFloatValue() : 2.0f);

    if (args[1] == "--host" && args.size() >= 3)
        return hostCheck (args[2]);

    std::printf ("GillTool --snapshot <folder> [scale] | --host <plugin>\n");
    return 2;
}
