// Every AG plugin is this file with a different AG_KIND (set by CMakeLists.txt).

#include "EffectProcessor.h"

juce::AudioProcessor* JUCE_CALLTYPE createPluginFilter()
{
    return new ag::EffectProcessor (AG_KIND);
}
