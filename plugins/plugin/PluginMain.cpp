// Every Gill plugin is this file with a different GILL_KIND (set by CMakeLists.txt).

#include "EffectProcessor.h"

juce::AudioProcessor* JUCE_CALLTYPE createPluginFilter()
{
    return new gill::EffectProcessor (GILL_KIND);
}
