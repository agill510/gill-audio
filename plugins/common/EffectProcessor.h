#pragma once

#include "GillEffect.h"
#include "PresetManager.h"

#include <juce_audio_processors/juce_audio_processors.h>
#include <array>
#include <atomic>

namespace gill
{
/** Factory presets for each effect (Presets.cpp). */
std::vector<FactoryPreset> factoryPresetsFor (int kind);

/** Any of the Gill effects as a plugin: the Rust effect does the sound, this connects it to the host. */
class EffectProcessor : public juce::AudioProcessor
{
public:
    explicit EffectProcessor (int kind);
    ~EffectProcessor() override;

    const int kind;
    juce::AudioProcessorValueTreeState apvts;
    PresetManager presets;

    /** The effect's readouts (gain reduction, levels), as of the last block. */
    float meter (int index) const { return meters[(size_t) juce::jlimit (0, 3, index)].load (std::memory_order_relaxed); }

    /** The song's tempo, as the host last reported it. */
    double tempo() const { return bpm.load (std::memory_order_relaxed); }

    double currentSampleRate() const { return getSampleRate() > 0.0 ? getSampleRate() : 48000.0; }

    /** Convolver: loads an impulse response file for the Custom space, and switches to it when
        `select`. Not on the audio thread. Returns an error, or an empty string. */
    juce::String loadImpulseResponse (const juce::File&, bool select = true);
    juce::String customImpulseName() const;
    const std::vector<float>& customImpulseEnvelope() const { return customEnvelope; }
    double customImpulseSeconds() const { return customSeconds; }

    bool isBusesLayoutSupported (const BusesLayout&) const override;
    void prepareToPlay (double sampleRate, int samplesPerBlock) override;
    void releaseResources() override {}
    void processBlock (juce::AudioBuffer<float>&, juce::MidiBuffer&) override;
    using AudioProcessor::processBlock;

    juce::AudioProcessorEditor* createEditor() override;
    bool hasEditor() const override { return true; }

    const juce::String getName() const override { return kindName (kind); }
    bool acceptsMidi() const override { return false; }
    bool producesMidi() const override { return false; }
    double getTailLengthSeconds() const override;

    int getNumPrograms() override { return 1; }
    int getCurrentProgram() override { return 0; }
    void setCurrentProgram (int) override {}
    const juce::String getProgramName (int) override { return {}; }
    void changeProgramName (int, const juce::String&) override {}

    void getStateInformation (juce::MemoryBlock&) override;
    void setStateInformation (const void* data, int size) override;

private:
    Fx fx;
    GillIrSender* irSender = nullptr;
    std::vector<std::atomic<float>*> values;
    std::vector<float> sent;
    std::array<std::atomic<float>, 4> meters {};
    std::atomic<double> bpm { 120.0 };
    double sentTempo = 0.0;
    juce::AudioBuffer<float> scratch;
    juce::File customFile;
    std::vector<float> customEnvelope;
    double customSeconds = 0.0;
    /** The sample rate the custom impulse response was converted for. */
    double customRate = 0.0;

    JUCE_DECLARE_NON_COPYABLE_WITH_LEAK_DETECTOR (EffectProcessor)
};
} // namespace gill
