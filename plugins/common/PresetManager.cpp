#include "PresetManager.h"

namespace gill
{
namespace
{
    const juce::Identifier nameProperty ("presetName");
    const juce::Identifier factoryProperty ("presetFactory");
    const juce::Identifier fileProperty ("presetFile");
    const juce::Identifier rootTag ("AGPreset"); // as preset files have said since the plugins were AG-*

    /** A name that works as a file name everywhere, without the spaces a user typed at either end. */
    juce::String cleanName (const juce::String& name)
    {
        return juce::File::createLegalFileName (name.trim()).substring (0, 64).trim();
    }
} // namespace

PresetManager::PresetManager (juce::AudioProcessorValueTreeState& state, juce::StringArray parameterIds, std::vector<FactoryPreset> factoryPresets,
                              juce::File presetDirectory)
    : apvts (state), ids (std::move (parameterIds)), factory (std::move (factoryPresets)), directory (std::move (presetDirectory))
{
}

juce::File PresetManager::defaultDirectory (const juce::String& plugin)
{
    auto base = juce::File::getSpecialLocation (juce::File::userApplicationDataDirectory);
   #if JUCE_MAC
    base = base.getChildFile ("Application Support");
   #endif
    const auto presets = base.getChildFile ("Gill Plugins").getChildFile (plugin).getChildFile ("Presets");

    // Presets saved when the plugins were called AG-* come along the first time.
    const auto old = base.getChildFile ("AG Plugins").getChildFile (plugin.replace ("Gill-", "AG-")).getChildFile ("Presets");

    if (! presets.exists() && old.isDirectory())
        old.copyDirectoryTo (presets);

    return presets;
}

std::map<juce::String, float> PresetManager::factoryValues (int index) const
{
    std::map<juce::String, float> values;

    for (const auto& id : ids)
        if (auto* parameter = apvts.getParameter (id))
            values[id] = parameter->convertFrom0to1 (parameter->getDefaultValue());

    if (index >= 0 && index < (int) factory.size())
        for (const auto& [id, value] : factory[(size_t) index].values)
            values[id] = value;

    return values;
}

std::vector<PresetManager::Entry> PresetManager::factoryPresets() const
{
    std::vector<Entry> list;

    for (int i = 0; i < (int) factory.size(); ++i)
        list.push_back ({ factory[(size_t) i].name, i, {} });

    return list;
}

std::vector<PresetManager::Entry> PresetManager::userPresets() const
{
    std::vector<Entry> list;

    for (const auto& file : directory.findChildFiles (juce::File::findFiles, false, juce::String ("*") + fileExtension))
        list.push_back ({ file.getFileNameWithoutExtension(), -1, file });

    std::sort (list.begin(), list.end(), [] (const Entry& a, const Entry& b) { return a.name.compareNatural (b.name) < 0; });
    return list;
}

PresetManager::Entry PresetManager::current() const
{
    const auto& state = apvts.state;
    Entry entry;
    entry.name = state.getProperty (nameProperty).toString();
    entry.factoryIndex = entry.name.isEmpty() ? -1 : juce::jlimit (-1, (int) factory.size() - 1, (int) state.getProperty (factoryProperty, -1));
    const auto path = state.getProperty (fileProperty).toString();

    if (! entry.isFactory() && juce::File::isAbsolutePath (path))
        entry.file = juce::File (path);

    return entry;
}

void PresetManager::setCurrent (const Entry& entry)
{
    apvts.state.setProperty (nameProperty, entry.name, nullptr);
    apvts.state.setProperty (factoryProperty, entry.factoryIndex, nullptr);
    apvts.state.setProperty (fileProperty, entry.isFactory() ? juce::String() : entry.file.getFullPathName(), nullptr);
}

std::map<juce::String, float> PresetManager::currentValues() const
{
    std::map<juce::String, float> values;

    for (const auto& id : ids)
        if (auto* value = apvts.getRawParameterValue (id))
            values[id] = value->load();

    return values;
}

std::map<juce::String, float> PresetManager::referenceValues() const
{
    const auto entry = current();

    if (entry.isFactory())
        return factoryValues (entry.factoryIndex);

    return entry.file != juce::File() ? read (entry.file) : std::map<juce::String, float> {};
}

bool PresetManager::isModified() const
{
    if (current().name.isEmpty())
        return false;

    const auto reference = referenceValues();

    for (const auto& [id, value] : currentValues())
    {
        const auto stored = reference.find (id);
        auto* parameter = apvts.getParameter (id);

        if (stored == reference.end() || parameter == nullptr)
            return true;

        if (std::abs (parameter->convertTo0to1 (value) - parameter->convertTo0to1 (stored->second)) > 1.0e-4f)
            return true;
    }

    return false;
}

void PresetManager::apply (const std::map<juce::String, float>& values)
{
    for (const auto& [id, value] : values)
    {
        if (! ids.contains (id))
            continue;

        if (auto* parameter = apvts.getParameter (id))
        {
            parameter->beginChangeGesture();
            parameter->setValueNotifyingHost (parameter->convertTo0to1 (value));
            parameter->endChangeGesture();
        }
    }
}

void PresetManager::load (const Entry& entry)
{
    if (entry.isFactory())
    {
        if (entry.factoryIndex >= (int) factory.size())
            return;

        apply (factoryValues (entry.factoryIndex));
    }
    else
    {
        const auto values = read (entry.file);

        if (values.empty())
            return;

        apply (values);
    }

    setCurrent (entry);
}

juce::File PresetManager::fileFor (const juce::String& name) const
{
    return directory.getChildFile (name + fileExtension);
}

juce::String PresetManager::uniqueName (const juce::String& base) const
{
    const auto loaded = current();
    const auto stem = cleanName (base).isNotEmpty() ? cleanName (base) : juce::String ("My Preset");
    juce::StringArray taken;

    for (const auto& entry : factoryPresets())
        taken.add (entry.name);

    // The loaded user preset doesn't block its own name (renaming "my take" to "My Take" is fine).
    for (const auto& entry : userPresets())
        if (loaded.isFactory() || entry.file != loaded.file)
            taken.add (entry.name);

    auto name = stem;

    for (int n = 2; taken.contains (name, true); ++n)
        name = stem + " " + juce::String (n);

    return name;
}

PresetManager::Entry PresetManager::save()
{
    const auto loaded = current();

    if (! loaded.isFactory() && loaded.name.isNotEmpty() && loaded.file != juce::File())
    {
        if (write (loaded.file, currentValues()))
            return loaded;
    }

    return saveAsNew (loaded.name);
}

PresetManager::Entry PresetManager::saveAsNew (const juce::String& base)
{
    // Numbered against every preset, the loaded one included: this never overwrites anything.
    const auto previous = current();
    setCurrent ({});
    const auto name = uniqueName (cleanName (base).isNotEmpty() ? base : juce::String ("My Preset"));
    const Entry created { name, -1, fileFor (name) };

    if (! write (created.file, currentValues()))
    {
        setCurrent (previous);
        return {};
    }

    setCurrent (created);
    return created;
}

bool PresetManager::rename (const juce::String& newName)
{
    if (cleanName (newName).isEmpty())
        return false;

    const auto loaded = current();
    const auto name = uniqueName (newName);
    const auto target = fileFor (name);
    const auto values = currentValues();
    const bool replacing = ! loaded.isFactory() && loaded.file.existsAsFile();

    if (replacing && loaded.file == target && loaded.file.getFullPathName() != target.getFullPathName())
    {
        // Only the case changes, on a file system that ignores case: go through a temporary name,
        // since moving a file onto "itself" would delete it.
        const auto temporary = directory.getNonexistentChildFile ("rename", fileExtension, false);

        if (! loaded.file.moveFileTo (temporary))
            return false;

        if (! write (target, values))
        {
            temporary.moveFileTo (loaded.file);
            return false;
        }

        temporary.deleteFile();
    }
    else
    {
        if (! write (target, values))
            return false;

        if (replacing && loaded.file != target)
            loaded.file.deleteFile();
    }

    setCurrent ({ name, -1, target });
    return true;
}

bool PresetManager::deleteCurrent()
{
    const auto loaded = current();

    if (loaded.isFactory() || loaded.name.isEmpty())
        return false;

    if (loaded.file.existsAsFile() && ! loaded.file.deleteFile())
        return false;

    setCurrent ({});
    return true;
}

bool PresetManager::write (const juce::File& file, const std::map<juce::String, float>& values) const
{
    if (! directory.createDirectory())
        return false;

    juce::XmlElement root (rootTag);
    root.setAttribute ("version", 1);

    for (const auto& [id, value] : values)
    {
        auto* child = root.createNewChildElement ("PARAM");
        child->setAttribute ("id", id);
        child->setAttribute ("value", value);
    }

    return root.writeTo (file);
}

std::map<juce::String, float> PresetManager::read (const juce::File& file)
{
    std::map<juce::String, float> values;
    const auto xml = juce::parseXML (file);

    if (xml == nullptr || ! xml->hasTagName (rootTag))
        return values;

    for (auto* child : xml->getChildWithTagNameIterator ("PARAM"))
        if (child->hasAttribute ("id") && child->hasAttribute ("value"))
            values[child->getStringAttribute ("id")] = (float) child->getDoubleAttribute ("value");

    return values;
}
} // namespace gill
