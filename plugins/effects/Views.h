#pragma once

// The nine effect windows. Each is an EffectView laid out at its own fixed size.

#include "EffectView.h"

namespace gill
{
std::unique_ptr<EffectView> makeEqView (EffectProcessor&);
std::unique_ptr<EffectView> makeCompressorView (EffectProcessor&);
std::unique_ptr<EffectView> makeLimiterView (EffectProcessor&);
std::unique_ptr<EffectView> makeSaturatorView (EffectProcessor&);
std::unique_ptr<EffectView> makeDelayView (EffectProcessor&);
std::unique_ptr<EffectView> makeChorusView (EffectProcessor&);
std::unique_ptr<EffectView> makeReverbView (EffectProcessor&);
std::unique_ptr<EffectView> makeConvolverView (EffectProcessor&);
std::unique_ptr<EffectView> makeTuneView (EffectProcessor&);

/** Tells when what a display shows has changed, so it repaints only then. */
struct ChangeWatch
{
    double last = -1.0;

    bool changed (std::initializer_list<float> values)
    {
        double sum = 0.0, k = 1.0;

        for (float v : values)
            sum += (k += 0.731) * v;

        const bool different = sum != last;
        last = sum;
        return different;
    }
};

/** Shared drawing for the displays. */
namespace draw
{
    /** The quiet frame every display sits in. */
    inline void frame (juce::Graphics& g, juce::Rectangle<float> area)
    {
        g.setColour (palette::panel.withAlpha (0.55f));
        g.fillRoundedRectangle (area, 10.0f);
        g.setColour (palette::line);
        g.drawRoundedRectangle (area.reduced (0.5f), 10.0f, 1.0f);
    }

    inline void gridLine (juce::Graphics& g, float x1, float y1, float x2, float y2, bool strong = false)
    {
        g.setColour (strong ? palette::lineBright : palette::line);
        g.drawLine (x1, y1, x2, y2, 1.0f);
    }

    inline void label (juce::Graphics& g, const juce::String& text, juce::Rectangle<float> area, juce::Justification j,
                       juce::Colour colour = palette::textFaint)
    {
        g.setColour (colour);
        g.setFont (captionFont (10.0f));
        g.drawText (text, area, j);
    }

    /** A big readout: the number in light Plex Sans, a caption over it. */
    inline void readout (juce::Graphics& g, const juce::String& caption, const juce::String& value, juce::Rectangle<float> area,
                         juce::Colour colour = palette::text)
    {
        g.setColour (palette::textDim);
        g.setFont (captionFont());
        g.drawText (caption.toUpperCase(), area.removeFromTop (16.0f), juce::Justification::centredLeft);
        g.setColour (colour);
        g.setFont (sansFont (34.0f, Weight::light));
        g.drawText (value, area, juce::Justification::topLeft);
    }

    /** dB written the house way, with a real minus sign. */
    inline juce::String db (float value, int decimals = 1)
    {
        const auto text = juce::String (std::abs (value), decimals);
        return (value < -0.05f ? juce::String::fromUTF8 ("\xe2\x88\x92") : juce::String()) + text + " dB";
    }
} // namespace draw
} // namespace gill
