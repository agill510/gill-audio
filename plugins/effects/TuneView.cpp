// Gill-Tune's window: voice, key and scale; a tuner (the note being tuned to, how far the voice is
// from it and where it comes out); then the knobs.

#include "Views.h"

namespace gill
{
namespace
{
    const char* const noteNames[] = { "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B" };

    class TuneView final : public EffectView
    {
    public:
        explicit TuneView (EffectProcessor& p) : EffectView (p, width, 706)
        {
            for (auto* id : { "voice", "key", "scale" })
            {
                auto& box = menus.emplace_back (std::make_unique<juce::ComboBox>());

                if (auto* choice = dynamic_cast<juce::AudioParameterChoice*> (p.apvts.getParameter (id)))
                    box->addItemList (choice->choices, 1);

                addAndMakeVisible (*box);
                attachments.push_back (std::make_unique<juce::ComboBoxParameterAttachment> (*p.apvts.getParameter (id), *box));
            }

            for (auto* id : { "retune", "transition", "humanize", "vibratoDepth", "formant" })
                top.push_back (&addKnob (id));

            for (auto* id : { "tracking", "amount", "mix", "tuning" })
                bottom.push_back (&addKnob (id));
        }

        void resized() override
        {
            EffectView::resized();
            menus[0]->setBounds (margin + 52, contentTop, 150, 28);
            menus[1]->setBounds (margin + 252, contentTop, 90, 28);
            menus[2]->setBounds (margin + 404, contentTop, width - 2 * margin - 404, 28);
            layoutRow (top, 452, 96, width);
            layoutRow (bottom, 570, 96, width);
        }

        void paint (juce::Graphics& g) override
        {
            using namespace juce;
            EffectView::paint (g);
            drawCaption (g, "VOICE", { margin, contentTop, 52, 28 });
            drawCaption (g, "KEY", { margin + 216, contentTop, 36, 28 });
            drawCaption (g, "SCALE", { margin + 356, contentTop, 48, 28 });

            const auto area = gaugeArea().toFloat();
            draw::frame (g, area);

            const float input = processor.meter (0), output = processor.meter (1), target = processor.meter (2);
            const bool voiced = processor.meter (3) >= 0.5f && target >= 0.0f;
            const float sung = voiced ? jlimit (-50.0f, 50.0f, (input - target) * 100.0f) : 0.0f;
            const float tuned = voiced ? jlimit (-50.0f, 50.0f, (output - target) * 100.0f) : 0.0f;
            const bool inTune = voiced && std::abs (tuned) < 5.0f;

            // The arc: -50 at the lower left, 0 at the top, +50 at the lower right.
            const Point<float> centre (area.getCentreX(), area.getY() + 206.0f);
            const float radius = 156.0f;
            auto angle = [] (float cents) { return MathConstants<float>::pi * (1.5f + 0.38f * cents / 50.0f); };
            auto at = [&] (float cents, float r) { return centre + Point<float> (std::cos (angle (cents)), std::sin (angle (cents))) * r; };

            Path arc;
            arc.startNewSubPath (at (-50.0f, radius));

            for (int k = 1; k <= 60; ++k)
                arc.lineTo (at (-50.0f + 100.0f * (float) k / 60.0f, radius));

            g.setColour (palette::lineBright);
            g.strokePath (arc, PathStrokeType (2.0f));

            for (int k = -10; k <= 10; ++k)
            {
                const float cents = 5.0f * (float) k;
                g.setColour (palette::textFaint);
                g.drawLine (Line<float> (at (cents, radius + 4.0f), at (cents, radius + (k % 5 == 0 ? 14.0f : 9.0f))), 1.0f);
            }

            for (auto [cents, text] : { std::pair { -50.0f, String::fromUTF8 ("\xe2\x88\x92" "50") }, std::pair { 0.0f, String ("0") },
                                        std::pair { 50.0f, String ("+50") } })
            {
                const auto p = at (cents, radius + 26.0f);
                draw::label (g, text, { p.x - 20.0f, p.y - 7.0f, 40.0f, 14.0f }, Justification::centred);
            }

            Path lit;
            lit.startNewSubPath (at (-5.0f, radius));

            for (int k = 1; k <= 10; ++k)
                lit.lineTo (at (-5.0f + (float) k, radius));

            g.setColour (palette::accent.withAlpha (inTune ? 1.0f : 0.25f));
            g.strokePath (lit, PathStrokeType (4.0f, PathStrokeType::curved, PathStrokeType::rounded));

            // The sung pitch: a needle near the arc; the tuned pitch: a dot on it.
            const float presence = voiced ? 1.0f : 0.15f;
            g.setColour (palette::input.withAlpha (presence));
            g.drawLine (Line<float> (at (sung, radius - 46.0f), at (sung, radius - 8.0f)), 2.0f);
            g.drawEllipse (Rectangle<float> (10.0f, 10.0f).withCentre (at (sung, radius - 8.0f)), 1.5f);
            g.setColour (palette::accentBright.withAlpha (presence));
            g.fillEllipse (Rectangle<float> (14.0f, 14.0f).withCentre (at (tuned, radius)));

            // The note, big, with its octave.
            const int note = (int) std::lround (target);
            const String name = voiced ? String (noteNames[((note % 12) + 12) % 12]) : String::fromUTF8 ("\xe2\x80\x94");
            const String octave = voiced ? String (note / 12 - 1) : String();
            const auto big = sansFont (64.0f, Weight::light), small = sansFont (26.0f, Weight::light);
            const float bigWidth = GlyphArrangement::getStringWidth (big, name), smallWidth = GlyphArrangement::getStringWidth (small, octave);
            const float left = centre.x - (bigWidth + smallWidth) / 2.0f;
            g.setColour (voiced ? palette::text : palette::textFaint);
            g.setFont (big);
            g.drawText (name, Rectangle<float> (left, centre.y - 124.0f, bigWidth + 4.0f, 80.0f), Justification::centredLeft);
            g.setColour (palette::textDim);
            g.setFont (small);
            g.drawText (octave, Rectangle<float> (left + bigWidth + 2.0f, centre.y - 94.0f, smallWidth + 4.0f, 40.0f), Justification::centredLeft);

            const String status = ! voiced ? "LISTENING"
                                  : inTune ? "IN TUNE"
                                           : (tuned > 0.0f ? "SHARP " : "FLAT ") + String (std::abs (tuned), 0) + String::fromUTF8 ("\xc2\xa2");
            draw::label (g, status, { centre.x - 80.0f, centre.y - 34.0f, 160.0f, 14.0f }, Justification::centred,
                         inTune ? palette::accent : palette::textFaint);

            auto cents = [voiced] (float v)
            {
                if (! voiced)
                    return String::fromUTF8 ("\xe2\x80\x94");

                const int rounded = roundToInt (v);
                return (rounded > 0 ? "+" : rounded < 0 ? String::fromUTF8 ("\xe2\x88\x92") : String()) + String (std::abs (rounded))
                       + String::fromUTF8 ("\xc2\xa2");
            };

            draw::label (g, "SUNG", { area.getX() + 20.0f, area.getBottom() - 54.0f, 80.0f, 12.0f }, Justification::centredLeft);
            draw::label (g, "OUTPUT", { area.getRight() - 100.0f, area.getBottom() - 54.0f, 80.0f, 12.0f }, Justification::centredRight);
            g.setFont (sansFont (20.0f));
            g.setColour (palette::text);
            g.drawText (cents (sung), Rectangle<float> (area.getX() + 20.0f, area.getBottom() - 40.0f, 100.0f, 26.0f), Justification::centredLeft);
            g.setColour (palette::accentBright);
            g.drawText (cents (tuned), Rectangle<float> (area.getRight() - 120.0f, area.getBottom() - 40.0f, 100.0f, 26.0f), Justification::centredRight);

            // Gill-Tune's engine is SnapTune's: its author is credited wherever it shows.
            draw::label (g, "PITCH ENGINE: SNAPTUNE BY NICO FERNANDEZ, AGPL-3.0", { (float) margin, 676.0f, (float) (width - 2 * margin), 14.0f },
                         Justification::centred);
        }

    private:
        static constexpr int width = 680;

        juce::Rectangle<int> gaugeArea() const { return { margin, contentTop + 44, width - 2 * margin, 270 }; }

        void update() override
        {
            if (watch.changed ({ processor.meter (0), processor.meter (1), processor.meter (2), processor.meter (3) }))
                repaint (gaugeArea());
        }

        std::vector<std::unique_ptr<juce::ComboBox>> menus;
        std::vector<std::unique_ptr<juce::ComboBoxParameterAttachment>> attachments;
        std::vector<Knob*> top, bottom;
        ChangeWatch watch;
    };
} // namespace

std::unique_ptr<EffectView> makeTuneView (EffectProcessor& p)
{
    return std::make_unique<TuneView> (p);
}
} // namespace gill
