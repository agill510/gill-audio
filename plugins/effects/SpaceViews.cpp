// Gill-Delay, Gill-PolyChorus, Gill-Reverb and Gill-Convolver windows.

#include "Views.h"

namespace gill
{
namespace
{
    constexpr int width = 720;
    const juce::String dash = juce::String::fromUTF8 ("\xe2\x80\x93");

    juce::String milliseconds (float ms)
    {
        return ms >= 1000.0f ? juce::String (ms / 1000.0f, 2) + " s" : juce::String (juce::roundToInt (ms)) + " ms";
    }

    /** Time ticks along the bottom of a display: a step that gives four to eight of them. */
    void timeTicks (juce::Graphics& g, juce::Rectangle<float> plot, float spanMs, std::function<float (float)> toX)
    {
        float step = 50.0f;

        for (float candidate : { 50.0f, 100.0f, 250.0f, 500.0f, 1000.0f, 2000.0f, 5000.0f })
        {
            step = candidate;

            if (spanMs / candidate <= 8.0f)
                break;
        }

        for (float t = step; t < spanMs; t += step)
        {
            draw::gridLine (g, toX (t), plot.getY(), toX (t), plot.getBottom());
            draw::label (g, milliseconds (t), { toX (t) - 30.0f, plot.getBottom() + 3.0f, 60.0f, 12.0f }, juce::Justification::centred);
        }
    }

} // namespace

//==============================================================================
// Gill-Delay

namespace
{
    class DelayView final : public EffectView
    {
    public:
        explicit DelayView (EffectProcessor& p) : EffectView (p, width, 520)
        {
            sync = &addChips ("sync", { "Sync" });
            mode = &addChips ("mode");
            time = &addKnob ("time");
            note = &addKnob ("note", "Time");

            for (auto* id : { "feedback", "offset", "low_cut", "high_cut", "mix" })
                rest.push_back (&addKnob (id));

            sync->onChange = [this] { showTime(); };
            mode->onChange = [this] { showTime(); };
            showTime();
        }

        void resized() override
        {
            EffectView::resized();
            sync->setBounds (margin, 328, sync->idealWidth(), 28);
            mode->setBounds (width - margin - mode->idealWidth(), 328, mode->idealWidth(), 28);
            std::vector<Knob*> row { time };
            row.insert (row.end(), rest.begin(), rest.end());
            layoutRow (row, 384, 104, width);
            note->setBounds (time->getBounds());
        }

        void paint (juce::Graphics& g) override
        {
            using namespace juce;
            EffectView::paint (g);
            const auto area = Rectangle<float> ((float) margin, (float) contentTop, (float) (width - 2 * margin), 200.0f);
            draw::frame (g, area);
            const auto plot = area.reduced (40.0f, 22.0f).withTrimmedTop (10.0f);

            const float ms = gill_fx_meter (shadow.get(), 0);
            const float feedback = value ("feedback") / 100.0f * 0.98f;
            const bool pingPong = value ("mode") >= 0.5f;
            const float offset = pingPong ? 0.0f : value ("offset");
            const float span = jlimit (600.0f, 4000.0f, ms * 6.5f);
            auto toX = [&] (float t) { return plot.getX() + t / span * plot.getWidth(); };
            const float mid = plot.getCentreY();

            timeTicks (g, plot, span, toX);
            draw::gridLine (g, plot.getX(), mid, plot.getRight(), mid, true);
            draw::label (g, "L", { area.getX() + 14.0f, plot.getY(), 20.0f, 14.0f }, Justification::centredLeft, palette::textDim);
            draw::label (g, "R", { area.getX() + 14.0f, plot.getBottom() - 14.0f, 20.0f, 14.0f }, Justification::centredLeft, palette::textDim);

            // The dry hit, then each repeat at its level: left above the line, right below.
            auto echo = [&] (float t, float level, bool left, bool right, bool dry)
            {
                if (t < 0.0f || t > span || level < 0.004f)
                    return;

                const float x = toX (t);
                const float h = (plot.getHeight() * 0.5f - 4.0f) * level;
                g.setColour (dry ? palette::textFaint : palette::accent.withAlpha (0.35f + 0.65f * level));

                if (left)
                    g.fillRoundedRectangle (Rectangle<float> (x - 3.0f, mid - h - 2.0f, 6.0f, h), 3.0f);

                if (right)
                    g.fillRoundedRectangle (Rectangle<float> (x - 3.0f, mid + 2.0f, 6.0f, h), 3.0f);
            };

            echo (0.0f, 1.0f, true, true, true);
            float level = 1.0f;

            for (int k = 1; k < 64 && ms * k <= span; ++k)
            {
                if (pingPong)
                {
                    echo (ms * k, level, k % 2 == 1, k % 2 == 0, false);
                }
                else
                {
                    echo (ms * k - offset / 2.0f * k, level, true, false, false);
                    echo (ms * k + offset / 2.0f * k, level, false, true, false);
                }

                level *= feedback;
            }

            // What the time is, in words.
            const bool synced = value ("sync") >= 0.5f;
            const auto words = synced ? choices (processor.kind, paramIndex (processor.kind, "note"))[roundToInt (value ("note"))]
                                            + String::fromUTF8 ("  \xc2\xb7  ") + milliseconds (ms)
                                      : milliseconds (ms);
            g.setColour (palette::text);
            g.setFont (sansFont (16.0f, Weight::medium));
            g.drawText (words, Rectangle<float> (area.getRight() - 260.0f, area.getY() + 8.0f, 244.0f, 20.0f),
                        Justification::centredRight);
        }

    private:
        void showTime()
        {
            const bool synced = value ("sync") >= 0.5f;
            note->setVisible (synced);
            time->setVisible (! synced);

            // Offset spreads the sides in stereo mode; ping-pong doesn't use it.
            const bool stereo = value ("mode") < 0.5f;
            rest[1]->setEnabled (stereo);
            rest[1]->setAlpha (stereo ? 1.0f : 0.4f);
        }

        void update() override
        {
            if (watch.changed ({ gill_fx_meter (shadow.get(), 0), value ("feedback"), value ("mode"), value ("offset"), value ("sync"), value ("note") }))
                repaint (0, contentTop, width, 210);
        }

        ChipGroup *sync = nullptr, *mode = nullptr;
        Knob *time = nullptr, *note = nullptr;
        std::vector<Knob*> rest;
        ChangeWatch watch;
    };
} // namespace

std::unique_ptr<EffectView> makeDelayView (EffectProcessor& p)
{
    return std::make_unique<DelayView> (p);
}

//==============================================================================
// Gill-PolyChorus

namespace
{
    class ChorusView final : public EffectView
    {
    public:
        explicit ChorusView (EffectProcessor& p) : EffectView (p, width, 516)
        {
            voices = &addChips ("voices", { "2", "3", "4", "5", "6", "7", "8" });

            for (auto* id : { "rate", "depth", "delay", "spread", "feedback", "tone", "mix" })
                row.push_back (&addKnob (id));
        }

        void resized() override
        {
            EffectView::resized();
            voices->setBounds (margin + 84, 328, voices->idealWidth(), 28);
            layoutRow (row, 384, 92, width);
        }

        void paint (juce::Graphics& g) override
        {
            using namespace juce;
            EffectView::paint (g);
            const auto area = Rectangle<float> ((float) margin, (float) contentTop, (float) (width - 2 * margin), 200.0f);
            draw::frame (g, area);
            draw::label (g, "VOICES", { (float) margin, 335.0f, 80.0f, 14.0f }, Justification::centredLeft, palette::textDim);

            const int n = roundToInt (value ("voices")) + 2;
            const float rate = value ("rate"), depth = value ("depth") / 10.0f, spread = value ("spread") / 100.0f;
            const auto lanes = area.reduced (24.0f, 16.0f).withTrimmedBottom (38.0f);
            const float laneHeight = lanes.getHeight() / n;
            const float cycles = jlimit (0.75f, 6.0f, rate * 1.5f);

            // Each voice's sweep, at its own phase (moving with time).
            for (int v = 0; v < n; ++v)
            {
                const float centre = lanes.getY() + laneHeight * (v + 0.5f);
                const float phase = (float) v / n + (float) (now * rate * (1.0 + 0.06 * (2.0 * v / juce::jmax (1, n - 1) - 1.0)));
                Path wave;

                for (int i = 0; i <= 160; ++i)
                {
                    const float x = lanes.getX() + lanes.getWidth() * i / 160.0f;
                    const float y = centre - std::sin (MathConstants<float>::twoPi * (cycles * i / 160.0f + phase)) * laneHeight * 1.1f * (0.12f + depth);
                    i == 0 ? wave.startNewSubPath (x, y) : wave.lineTo (x, y);
                }

                g.setColour (palette::accent.withAlpha (0.45f + 0.55f * v / jmax (1, n - 1)));
                g.strokePath (wave, PathStrokeType (1.8f, PathStrokeType::curved, PathStrokeType::rounded));
            }

            // Where each voice sits from left to right.
            const float y = area.getBottom() - 22.0f;
            const float left = area.getX() + 60.0f, right = area.getRight() - 60.0f;
            draw::gridLine (g, left, y, right, y, true);
            draw::label (g, "L", { left - 30.0f, y - 7.0f, 20.0f, 14.0f }, Justification::centredRight, palette::textDim);
            draw::label (g, "R", { right + 10.0f, y - 7.0f, 20.0f, 14.0f }, Justification::centredLeft, palette::textDim);

            for (int v = 0; v < n; ++v)
            {
                const float position = ((float) v / jmax (1, n - 1) * 2.0f - 1.0f) * spread;
                const float x = (left + right) * 0.5f + position * (right - left) * 0.5f;
                g.setColour (palette::accent.withAlpha (0.45f + 0.55f * v / jmax (1, n - 1)));
                g.fillEllipse (Rectangle<float> (9.0f, 9.0f).withCentre ({ x, y }));
            }
        }

        /** Sets the moment the waves are drawn at (the snapshot tool uses a fixed one). */
        double now = 0.0;

    private:
        void update() override
        {
            now = juce::Time::getMillisecondCounterHiRes() * 0.001;
            repaint (0, contentTop, width, 205);
        }

        ChipGroup* voices = nullptr;
        std::vector<Knob*> row;
    };
} // namespace

std::unique_ptr<EffectView> makeChorusView (EffectProcessor& p)
{
    return std::make_unique<ChorusView> (p);
}

//==============================================================================
// Gill-Reverb

namespace
{
    class ReverbView final : public EffectView
    {
    public:
        explicit ReverbView (EffectProcessor& p) : EffectView (p, width, 482)
        {
            for (auto* id : { "predelay", "size", "decay", "damping", "diffusion", "low_cut", "width", "modulation", "mix" })
                row.push_back (&addKnob (id));
        }

        void resized() override
        {
            EffectView::resized();
            layoutRow (row, 354, 72, width);
        }

        void paint (juce::Graphics& g) override
        {
            using namespace juce;
            EffectView::paint (g);
            const auto area = Rectangle<float> ((float) margin, (float) contentTop, (float) (width - 2 * margin), 220.0f);
            draw::frame (g, area);
            const auto plot = area.reduced (40.0f, 22.0f).withTrimmedTop (34.0f);

            const float predelay = value ("predelay");
            const float decay = value ("decay") * 1000.0f;
            const float highs = decay * (1.0f - 0.75f * value ("damping") / 100.0f);
            const float swell = 4.0f + 36.0f * value ("size") / 100.0f;
            const float span = jlimit (500.0f, 22000.0f, (predelay + decay) * 1.15f);
            auto toX = [&] (float t) { return plot.getX() + t / span * plot.getWidth(); };
            auto toY = [&] (float db) { return plot.getY() - db / 60.0f * plot.getHeight(); };

            timeTicks (g, plot, span, toX);

            for (float db : { -20.0f, -40.0f })
                draw::gridLine (g, plot.getX(), toY (db), plot.getRight(), toY (db));

            draw::gridLine (g, plot.getX(), plot.getBottom(), plot.getRight(), plot.getBottom(), true);

            // The tail's level: silent through the predelay, a swell, then a straight fall in dB
            // that reaches -60 dB at the decay time. The highs fall sooner with damping.
            auto tail = [&] (float decayMs, bool closed)
            {
                Path path;
                path.startNewSubPath (toX (0.0f), plot.getBottom());
                path.lineTo (toX (predelay), plot.getBottom());

                for (int i = 0; i <= 200; ++i)
                {
                    const float t = predelay + (span - predelay) * i / 200.0f;
                    const float since = t - predelay;
                    const float rise = jmin (1.0f, since / swell);
                    const float db = jmax (-60.0f, -60.0f * since / decayMs + 20.0f * std::log10 (jmax (1.0e-3f, rise)));
                    path.lineTo (toX (t), toY (db));
                }

                if (closed)
                {
                    path.lineTo (toX (span), plot.getBottom());
                    path.closeSubPath();
                }

                return path;
            };

            g.setColour (palette::accent.withAlpha (0.14f));
            g.fillPath (tail (decay, true));
            g.setColour (palette::accentBright);
            g.strokePath (tail (decay, false), PathStrokeType (2.0f, PathStrokeType::curved, PathStrokeType::rounded));

            Path highsLine;
            PathStrokeType (1.5f).createDashedStroke (highsLine, tail (highs, false), std::array<float, 2> { 4.0f, 4.0f }.data(), 2);
            g.setColour (palette::input.withAlpha (0.8f));
            g.fillPath (highsLine);

            draw::label (g, "0 dB", { area.getX() + 6.0f, toY (0.0f) - 7.0f, 32.0f, 14.0f }, Justification::centredLeft);
            draw::label (g, String::fromUTF8 ("\xe2\x88\x92") + "60", { area.getX() + 6.0f, toY (-60.0f) - 7.0f, 32.0f, 14.0f }, Justification::centredLeft);

            // Readouts across the top.
            auto readout = [&] (float x, const String& caption, const String& text, Colour colour)
            {
                draw::label (g, caption, { x, area.getY() + 12.0f, 120.0f, 12.0f }, Justification::centredLeft, palette::textDim);
                g.setColour (colour);
                g.setFont (sansFont (15.0f, Weight::medium));
                g.drawText (text, Rectangle<float> (x + 74.0f, area.getY() + 8.0f, 90.0f, 20.0f), Justification::centredLeft);
            };

            readout (area.getX() + 40.0f, "DECAY", milliseconds (decay), palette::accentBright);
            readout (area.getX() + 210.0f, "HIGHS", milliseconds (highs), palette::input);
            readout (area.getX() + 380.0f, "PREDELAY", milliseconds (predelay), palette::text);
        }

    private:
        void update() override
        {
            if (watch.changed ({ value ("predelay"), value ("decay"), value ("damping"), value ("size") }))
                repaint (0, contentTop, width, 225);
        }

        std::vector<Knob*> row;
        ChangeWatch watch;
    };
} // namespace

std::unique_ptr<EffectView> makeReverbView (EffectProcessor& p)
{
    return std::make_unique<ReverbView> (p);
}

//==============================================================================
// Gill-Convolver

namespace
{
    constexpr int envelopePoints = 400;
    const char* builtinNames[] = { "Room", "Hall", "Plate" };

    class ConvolverView final : public EffectView
    {
    public:
        explicit ConvolverView (EffectProcessor& p) : EffectView (p, width, 516)
        {
            impulse = &addChips ("impulse");
            impulse->onChange = [this] { repaint (0, contentTop, width, 205); };
            load.setTooltip ("Load your own impulse response (WAV, AIFF, FLAC). It plays as Custom.");
            load.onClick = [this] { chooseFile(); };
            addAndMakeVisible (load);

            for (auto* id : { "predelay", "low_cut", "high_cut", "gain", "mix" })
                row.push_back (&addKnob (id));

            // The built-in spaces' shapes, worked out once.
            for (int i = 0; i < 3; ++i)
            {
                envelopes[(size_t) i].resize (envelopePoints);
                seconds[(size_t) i] = gill_convolver_builtin_envelope (i, p.currentSampleRate(), envelopes[(size_t) i].data(), envelopePoints);
            }
        }

        void resized() override
        {
            EffectView::resized();
            impulse->setBounds (margin, 328, impulse->idealWidth(), 28);
            load.setBounds (impulse->getRight() + 12, 328, 84, 28);
            layoutRow (row, 384, 112, width);
        }

        void paint (juce::Graphics& g) override
        {
            using namespace juce;
            EffectView::paint (g);
            const auto area = Rectangle<float> ((float) margin, (float) contentTop, (float) (width - 2 * margin), 200.0f);
            draw::frame (g, area);
            const auto plot = area.reduced (40.0f, 22.0f).withTrimmedTop (22.0f);

            const int choice = roundToInt (value ("impulse"));
            const bool custom = choice == 3;
            const auto& envelope = custom ? processor.customImpulseEnvelope() : envelopes[(size_t) jlimit (0, 2, choice)];
            const double length = custom ? processor.customImpulseSeconds() : seconds[(size_t) jlimit (0, 2, choice)];
            const String name = custom ? processor.customImpulseName() : String (builtinNames[jlimit (0, 2, choice)]);

            g.setColour (palette::text);
            g.setFont (sansFont (16.0f, Weight::medium));
            g.drawText (name.isNotEmpty() ? name : String ("Custom"), Rectangle<float> (area.getX() + 40.0f, area.getY() + 10.0f, 300.0f, 20.0f),
                        Justification::centredLeft);
            draw::label (g, length > 0.0 ? String (length, 2) + " s" : dash, { area.getRight() - 140.0f, area.getY() + 13.0f, 100.0f, 14.0f },
                         Justification::centredRight, palette::textDim);

            if (envelope.empty())
            {
                g.setColour (palette::textDim);
                g.setFont (sansFont (14.0f));
                g.drawText (message.isNotEmpty() ? message : String ("Load an impulse response: a recording of a space (WAV, AIFF, FLAC)"), plot,
                            Justification::centred);
                return;
            }

            timeTicks (g, plot, (float) length * 1000.0f, [&] (float t) { return plot.getX() + t / ((float) length * 1000.0f) * plot.getWidth(); });
            draw::gridLine (g, plot.getX(), plot.getCentreY(), plot.getRight(), plot.getCentreY(), true);

            // The response's peaks, mirrored: its shape over time.
            Path shape;
            const int n = (int) envelope.size();
            const float half = plot.getHeight() * 0.5f - 2.0f;
            shape.startNewSubPath (plot.getX(), plot.getCentreY());

            for (int i = 0; i < n; ++i)
                shape.lineTo (plot.getX() + plot.getWidth() * i / (n - 1), plot.getCentreY() - std::sqrt (envelope[(size_t) i]) * half);

            for (int i = n - 1; i >= 0; --i)
                shape.lineTo (plot.getX() + plot.getWidth() * i / (n - 1), plot.getCentreY() + std::sqrt (envelope[(size_t) i]) * half);

            shape.closeSubPath();
            g.setColour (palette::accent.withAlpha (0.55f));
            g.fillPath (shape);
            g.setColour (palette::accentBright);
            g.strokePath (shape, PathStrokeType (1.0f));

            if (message.isNotEmpty())
                draw::label (g, message, { plot.getX(), plot.getBottom() - 14.0f, plot.getWidth(), 14.0f }, Justification::centredRight, palette::accentBright);
        }

    private:
        void chooseFile()
        {
            chooser = std::make_unique<juce::FileChooser> ("Load an impulse response", juce::File(), "*.wav;*.aif;*.aiff;*.flac");
            chooser->launchAsync (juce::FileBrowserComponent::openMode | juce::FileBrowserComponent::canSelectFiles,
                                  [this] (const juce::FileChooser& c)
                                  {
                                      if (c.getResult() != juce::File())
                                      {
                                          message = processor.loadImpulseResponse (c.getResult());
                                          repaint();
                                      }
                                  });
        }

        void update() override {}

        ChipGroup* impulse = nullptr;
        ChipButton load { juce::String::fromUTF8 ("Load\xe2\x80\xa6") };
        std::vector<Knob*> row;
        std::array<std::vector<float>, 3> envelopes;
        std::array<double, 3> seconds {};
        std::unique_ptr<juce::FileChooser> chooser;
        juce::String message;
    };
} // namespace

std::unique_ptr<EffectView> makeConvolverView (EffectProcessor& p)
{
    return std::make_unique<ConvolverView> (p);
}
} // namespace gill
