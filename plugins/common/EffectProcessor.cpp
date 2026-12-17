#include "EffectProcessor.h"

#include <juce_audio_formats/juce_audio_formats.h>

namespace gill
{
namespace
{
    const juce::Identifier impulseFileProperty ("impulseFile");
    constexpr int envelopePoints = 400;

    /** Tail after the input stops, for hosts that stop processing silent tracks. */
    double tailSeconds (int kind)
    {
        switch (kind)
        {
            case GILL_DELAY: return 8.0;
            case GILL_REVERB: return 20.0;
            case GILL_CONVOLVER: return 10.0;
            case GILL_CHORUS: return 0.1;
            default: return 0.0;
        }
    }

    juce::StringArray allIds (int kind)
    {
        juce::StringArray ids;

        for (int i = 0; i < gill_param_count (kind); ++i)
            ids.add (paramId (kind, i));

        return ids;
    }
} // namespace

juce::AudioProcessorValueTreeState::ParameterLayout createParameterLayout (int kind)
{
    using namespace juce;
    AudioProcessorValueTreeState::ParameterLayout layout;

    for (int i = 0; i < gill_param_count (kind); ++i)
    {
        const auto info = paramInfo (kind, i);
        const ParameterID id { paramId (kind, i), 1 };
        const auto name = paramName (kind, i);

        if (info.unit == GILL_UNIT_TOGGLE)
        {
            layout.add (std::make_unique<AudioParameterBool> (id, name, info.default_value >= 0.5f));
        }
        else if (info.unit == GILL_UNIT_CHOICE)
        {
            layout.add (std::make_unique<AudioParameterChoice> (id, name, choices (kind, i), (int) info.default_value));
        }
        else
        {
            // The same knob travel as the effect's own table (logarithmic for frequencies and times).
            NormalisableRange<float> range (
                info.min, info.max,
                [kind, i] (float, float, float position) { return gill_param_from_normalized (kind, i, position); },
                [kind, i] (float, float, float value) { return gill_param_to_normalized (kind, i, value); },
                [] (float, float, float value) { return value; });

            auto attributes = AudioParameterFloatAttributes()
                                  .withStringFromValueFunction ([kind, i] (float value, int) { return formatValue (kind, i, value); })
                                  .withValueFromStringFunction ([] (const String& text) { return text.retainCharacters ("-.0123456789").getFloatValue(); });
            layout.add (std::make_unique<AudioParameterFloat> (id, name, range, info.default_value, attributes));
        }
    }

    return layout;
}

EffectProcessor::EffectProcessor (int effectKind)
    : AudioProcessor (BusesProperties()
                          .withInput ("Input", juce::AudioChannelSet::stereo(), true)
                          .withOutput ("Output", juce::AudioChannelSet::stereo(), true)),
      kind (effectKind),
      // "AGEffect": the tag saved plugin states carry since the plugins were called AG-*; kept so they load.
      apvts (*this, nullptr, "AGEffect", createParameterLayout (effectKind)),
      presets (apvts, allIds (effectKind), factoryPresetsFor (effectKind), PresetManager::defaultDirectory (kindName (effectKind))),
      fx (effectKind)
{
    for (int i = 0; i < gill_param_count (kind); ++i)
        values.push_back (apvts.getRawParameterValue (paramId (kind, i)));

    sent.assign (values.size(), std::numeric_limits<float>::quiet_NaN());

    if (kind == GILL_CONVOLVER)
        irSender = gill_convolver_take_sender (fx.get());

    if (presets.current().name.isEmpty() && ! presets.factoryPresets().empty())
        presets.load (presets.factoryPresets().front());
}

EffectProcessor::~EffectProcessor()
{
    gill_ir_sender_destroy (irSender);
}

bool EffectProcessor::isBusesLayoutSupported (const BusesLayout& layouts) const
{
    const auto& out = layouts.getMainOutputChannelSet();
    return (out == juce::AudioChannelSet::mono() || out == juce::AudioChannelSet::stereo()) && layouts.getMainInputChannelSet() == out;
}

void EffectProcessor::prepareToPlay (double sampleRate, int samplesPerBlock)
{
    // Settings first, so the effect starts on them instead of gliding there.
    for (size_t i = 0; i < values.size(); ++i)
    {
        sent[i] = values[i]->load();
        gill_fx_set_param (fx.get(), (int) i, sent[i]);
    }

    gill_fx_prepare (fx.get(), sampleRate, samplesPerBlock);
    scratch.setSize (2, juce::jmax (1, samplesPerBlock));
    setLatencySamples (gill_fx_latency (fx.get()));

    // A loaded impulse response converted for another rate (an old one, or a guess made before the
    // host said: a session reopened at 44.1 kHz) is converted again. The host has already set
    // getSampleRate() to the new rate by now, so the rate it was made for is what's compared.
    if (customFile.existsAsFile() && std::abs (customRate - sampleRate) > 0.5)
        loadImpulseResponse (customFile, false);
}

double EffectProcessor::getTailLengthSeconds() const
{
    return tailSeconds (kind);
}

void EffectProcessor::processBlock (juce::AudioBuffer<float>& buffer, juce::MidiBuffer&)
{
    juce::ScopedNoDenormals noDenormals;
    const int frames = buffer.getNumSamples();
    const int channels = juce::jmin (buffer.getNumChannels(), getTotalNumInputChannels());

    if (frames == 0 || channels == 0)
        return;

    // Only what changed goes to the effect.
    for (size_t i = 0; i < values.size(); ++i)
    {
        const float value = values[i]->load (std::memory_order_relaxed);

        if (value != sent[i])
        {
            sent[i] = value;
            gill_fx_set_param (fx.get(), (int) i, value);
        }
    }

    if (auto* head = getPlayHead())
        if (auto position = head->getPosition())
            if (auto hostBpm = position->getBpm(); hostBpm.hasValue() && *hostBpm != sentTempo)
            {
                sentTempo = *hostBpm;
                bpm.store (sentTempo, std::memory_order_relaxed);
                gill_fx_set_tempo (fx.get(), sentTempo);
            }

    if (channels >= 2)
    {
        gill_fx_process (fx.get(), buffer.getWritePointer (0), buffer.getWritePointer (1), frames);
    }
    else
    {
        // Mono: run the stereo effect on two copies and fold it back.
        for (int start = 0; start < frames; start += scratch.getNumSamples())
        {
            const int n = juce::jmin (scratch.getNumSamples(), frames - start);
            float* mono = buffer.getWritePointer (0, start);
            scratch.copyFrom (0, 0, mono, n);
            scratch.copyFrom (1, 0, mono, n);
            gill_fx_process (fx.get(), scratch.getWritePointer (0), scratch.getWritePointer (1), n);

            for (int i = 0; i < n; ++i)
                mono[i] = 0.5f * (scratch.getSample (0, i) + scratch.getSample (1, i));
        }
    }

    for (int m = 0; m < (int) meters.size(); ++m)
        meters[(size_t) m].store (gill_fx_meter (fx.get(), m), std::memory_order_relaxed);
}

juce::String EffectProcessor::loadImpulseResponse (const juce::File& file, bool select)
{
    if (irSender == nullptr)
        return "Only the convolver loads impulse responses.";

    juce::AudioFormatManager formats;
    formats.registerBasicFormats();
    std::unique_ptr<juce::AudioFormatReader> reader (formats.createReaderFor (file));

    if (reader == nullptr)
        return "Can't read " + file.getFileName() + " as audio.";

    // A file's header can claim any sample rate and length: anything past 768 kHz isn't real audio,
    // and taking it at its word could ask for more memory than there is (and take the DAW down).
    if (! (reader->sampleRate > 0.0 && reader->sampleRate <= 768000.0))
        return "Can't read " + file.getFileName() + " as audio.";

    const int frames = (int) juce::jlimit<juce::int64> (0, (juce::int64) (10.0 * reader->sampleRate), reader->lengthInSamples);

    if (frames <= 0)
        return file.getFileName() + " has no audio in it.";
    juce::AudioBuffer<float> audio (2, frames);
    reader->read (&audio, 0, frames, 0, true, true);

    if (reader->numChannels < 2)
        audio.copyFrom (1, 0, audio, 0, 0, frames);

    // To the plugin's sample rate.
    const double ratio = reader->sampleRate / currentSampleRate();
    const int converted = juce::jmax (1, (int) std::floor (frames / ratio));
    juce::AudioBuffer<float> out (2, converted);

    for (int c = 0; c < 2; ++c)
    {
        juce::LagrangeInterpolator interpolator;
        interpolator.process (ratio, audio.getReadPointer (c), out.getWritePointer (c), converted);
    }

    if (! gill_ir_sender_send (irSender, out.getReadPointer (0), out.getReadPointer (1), converted, currentSampleRate(),
                               file.getFileNameWithoutExtension().toRawUTF8()))
        return "The convolver is busy: try again in a moment.";

    gill_ir_sender_collect (irSender);
    customFile = file;
    customRate = currentSampleRate();
    customSeconds = converted / currentSampleRate();
    customEnvelope.assign (envelopePoints, 0.0f);
    float loudest = 0.0f;

    for (int k = 0; k < envelopePoints; ++k)
    {
        const int start = k * converted / envelopePoints;
        const int end = juce::jmax (start + 1, (k + 1) * converted / envelopePoints);
        const auto range = out.findMinMax (0, start, juce::jmin (end, converted) - start);
        customEnvelope[(size_t) k] = juce::jmax (std::abs (range.getStart()), std::abs (range.getEnd()));
        loudest = juce::jmax (loudest, customEnvelope[(size_t) k]);
    }

    for (auto& v : customEnvelope)
        v = loudest > 0.0f ? v / loudest : 0.0f;

    apvts.state.setProperty (impulseFileProperty, file.getFullPathName(), nullptr);

    if (auto* impulse = apvts.getParameter ("impulse"); impulse != nullptr && select)
    {
        impulse->beginChangeGesture();
        impulse->setValueNotifyingHost (impulse->convertTo0to1 (3.0f)); // Custom
        impulse->endChangeGesture();
    }

    return {};
}

juce::String EffectProcessor::customImpulseName() const
{
    return customFile.getFileNameWithoutExtension();
}

void EffectProcessor::getStateInformation (juce::MemoryBlock& destination)
{
    if (auto xml = apvts.copyState().createXml())
        copyXmlToBinary (*xml, destination);
}

void EffectProcessor::setStateInformation (const void* data, int size)
{
    auto xml = getXmlFromBinary (data, size);

    // Gill-Tune also takes the settings AG-Tune saved (same parameter ids, under its own tag).
    if (xml != nullptr && kind == GILL_TUNE && xml->hasTagName ("AGTune"))
    {
        juce::ValueTree state (apvts.state.getType());
        state.copyPropertiesAndChildrenFrom (juce::ValueTree::fromXml (*xml), nullptr);
        apvts.replaceState (state);
        return;
    }

    if (xml != nullptr && xml->hasTagName (apvts.state.getType()))
    {
        apvts.replaceState (juce::ValueTree::fromXml (*xml));
        const juce::File file (apvts.state.getProperty (impulseFileProperty).toString());

        if (kind == GILL_CONVOLVER && juce::File::isAbsolutePath (file.getFullPathName()) && file.existsAsFile())
            loadImpulseResponse (file, false);
    }
}
} // namespace gill
