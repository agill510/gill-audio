#pragma once

#include <juce_audio_processors/juce_audio_processors.h>

namespace gill
{
/** A factory preset: a name and the values it sets (parameters it doesn't name get their defaults). */
struct FactoryPreset
{
    juce::String name;
    std::vector<std::pair<juce::String, float>> values;
};

/** Factory and user presets for one plugin. A preset holds the parameters listed when it is made.

    User presets are files named after the preset (<name>.agtpreset, XML) in one folder. Factory
    presets can't be changed: saving or renaming while one is loaded makes a user preset instead.
    Which preset is loaded is kept in the plugin state, so a session reopens showing it.
    Message thread only. */
class PresetManager
{
public:
    struct Entry
    {
        juce::String name;
        int factoryIndex = -1; // >= 0 for a factory preset
        juce::File file;       // set for a user preset

        bool isFactory() const noexcept { return factoryIndex >= 0; }
    };

    static constexpr const char* fileExtension = ".agpreset";

    /** `parameterIds`: what a preset stores. `factory`: the built-in presets. User presets live in
        `directory` (see `defaultDirectory`). */
    PresetManager (juce::AudioProcessorValueTreeState&, juce::StringArray parameterIds, std::vector<FactoryPreset> factory, juce::File directory);

    /** ~/Library/Application Support/Gill Plugins/<plugin>/Presets on a Mac, the same under the user's app data elsewhere
        (presets from the AG Plugins folder are copied over the first time). */
    static juce::File defaultDirectory (const juce::String& plugin);

    const juce::StringArray& parameterIds() const { return ids; }

    juce::File getDirectory() const { return directory; }

    std::vector<Entry> factoryPresets() const;
    std::vector<Entry> userPresets() const; // sorted by name, case-insensitively

    /** The loaded preset, or an entry with an empty name when none is. */
    Entry current() const;

    /** True when the settings no longer match what the loaded preset holds. */
    bool isModified() const;

    void load (const Entry&);

    /** Overwrites the loaded user preset with the current settings, or, while a factory preset (or
        none) is loaded, saves them as a new user preset named after it. Returns the saved preset. */
    Entry save();

    /** Saves the current settings as a new user preset named `base` (numbered if taken) and loads it. */
    Entry saveAsNew (const juce::String& base);

    /** Gives the loaded preset a new name and saves the current settings into it. A factory preset
        (or none) becomes a new user preset with that name. Returns false for an empty name or a
        file that can't be written. A name already taken gets a number added. */
    bool rename (const juce::String& newName);

    /** Deletes the loaded user preset (the settings stay as they are). */
    bool deleteCurrent();

    /** `base`, or `base 2`, `base 3`... whichever no preset is called yet. */
    juce::String uniqueName (const juce::String& base) const;

private:
    std::map<juce::String, float> currentValues() const;
    std::map<juce::String, float> referenceValues() const;
    void apply (const std::map<juce::String, float>&);
    bool write (const juce::File&, const std::map<juce::String, float>&) const;
    static std::map<juce::String, float> read (const juce::File&);
    void setCurrent (const Entry&);
    juce::File fileFor (const juce::String& name) const;

    std::map<juce::String, float> factoryValues (int index) const;

    juce::AudioProcessorValueTreeState& apvts;
    juce::StringArray ids;
    std::vector<FactoryPreset> factory;
    juce::File directory;
};
} // namespace gill
