#pragma once

// C++ helpers around the Rust effects (crates/gill-dsp-ffi/include/gill_dsp.h).

#include <gill_dsp.h>
#include <juce_audio_processors/juce_audio_processors.h>

namespace gill
{
/** Reads text from one of the bridge's "write into a buffer" functions. */
template <typename Function>
juce::String readText (Function&& write)
{
    char buffer[256] = {};
    write (buffer, sizeof (buffer));
    return juce::String::fromUTF8 (buffer);
}

inline juce::String kindName (int kind)
{
    return readText ([kind] (char* b, size_t s) { gill_kind_name (kind, b, s); });
}

inline juce::String paramId (int kind, int index)
{
    return readText ([=] (char* b, size_t s) { gill_param_id (kind, index, b, s); });
}

inline juce::String paramName (int kind, int index)
{
    return readText ([=] (char* b, size_t s) { gill_param_name (kind, index, b, s); });
}

inline juce::String formatValue (int kind, int index, float value)
{
    return readText ([=] (char* b, size_t s) { gill_param_format (kind, index, value, b, s); });
}

inline GillParamInfo paramInfo (int kind, int index)
{
    GillParamInfo info {};
    gill_param_info (kind, index, &info);
    return info;
}

inline juce::StringArray choices (int kind, int index)
{
    juce::StringArray list;

    for (int c = 0; c < paramInfo (kind, index).choice_count; ++c)
        list.add (readText ([=] (char* b, size_t s) { gill_param_choice (kind, index, c, b, s); }));

    return list;
}

/** Index of a parameter by id, or -1. */
inline int paramIndex (int kind, const juce::String& id)
{
    for (int i = 0; i < gill_param_count (kind); ++i)
        if (paramId (kind, i) == id)
            return i;

    return -1;
}

/** Owns one effect instance. */
class Fx
{
public:
    explicit Fx (int kind) : handle (gill_fx_create (kind)) {}
    ~Fx() { gill_fx_destroy (handle); }
    Fx (const Fx&) = delete;
    Fx& operator= (const Fx&) = delete;

    GillFx* get() const noexcept { return handle; }

private:
    GillFx* handle;
};

/** The host parameters, built from the effect's own table: same ids, ranges, knob travel and text. */
juce::AudioProcessorValueTreeState::ParameterLayout createParameterLayout (int kind);
} // namespace gill
