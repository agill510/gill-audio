// Gill-EQ, Gill-Compressor, Gill-Limiter and Gill-Saturator windows.

#include "Views.h"

namespace gill
{
namespace
{
    constexpr int width = 720;

    void setParameter (EffectProcessor& p, const juce::String& id, float value)
    {
        if (auto* parameter = p.apvts.getParameter (id))
            parameter->setValueNotifyingHost (parameter->convertTo0to1 (value));
    }

    void beginGesture (EffectProcessor& p, const juce::String& id)
    {
        if (auto* parameter = p.apvts.getParameter (id))
            parameter->beginChangeGesture();
    }

    void endGesture (EffectProcessor& p, const juce::String& id)
    {
        if (auto* parameter = p.apvts.getParameter (id))
            parameter->endChangeGesture();
    }

    /** A meter level that jumps up and falls back slowly, as eyes like to read it. */
    struct Ballistic
    {
        float shown = -120.0f;

        float update (float level, float fallPerFrame = 0.8f)
        {
            shown = level > shown ? level : juce::jmax (level, shown - fallPerFrame);
            return shown;
        }
    };
} // namespace

//==============================================================================
// Gill-EQ

namespace
{
    struct Band
    {
        const char* label;
        const char* prefix;
        bool cut;
    };

    const Band bands[] = { { "Low Cut", "lowcut", true },  { "Low", "low", false },   { "Bell 1", "bell1", false }, { "Bell 2", "bell2", false },
                           { "Bell 3", "bell3", false },   { "High", "high", false }, { "High Cut", "highcut", true } };
    constexpr int bandCount = 7;
    constexpr float minHz = 20.0f, maxHz = 20000.0f, rangeDb = 18.0f;

    juce::String id (int band, const char* what)
    {
        return juce::String (bands[band].prefix) + "_" + what;
    }

    /** Band tabs: pick which band the controls below show. A dot marks the bands that are on. */
    class BandTabs final : public juce::Component
    {
    public:
        std::function<void (int)> onSelect;
        std::function<bool (int)> isOn;
        int selected = 2;

        void paint (juce::Graphics& g) override
        {
            for (int b = 0; b < bandCount; ++b)
            {
                const auto r = tab (b).toFloat().reduced (0.5f);
                const bool active = b == selected;
                g.setColour (active ? palette::accentDeep : palette::panel);
                g.fillRoundedRectangle (r, 6.0f);
                g.setColour (active ? palette::accent : palette::lineBright);
                g.drawRoundedRectangle (r, 6.0f, 1.0f);
                g.setColour (active ? palette::accentBright : palette::textDim);
                g.setFont (monoFont (10.5f, true).withExtraKerningFactor (0.06f));
                g.drawText (juce::String (bands[b].label).toUpperCase(), r.withTrimmedLeft (12.0f), juce::Justification::centred);

                if (isOn && isOn (b))
                {
                    g.setColour (active ? palette::accentBright : palette::accent);
                    g.fillEllipse (juce::Rectangle<float> (5.0f, 5.0f).withCentre ({ r.getX() + 12.0f, r.getCentreY() }));
                }
            }
        }

        void mouseUp (const juce::MouseEvent& e) override
        {
            for (int b = 0; b < bandCount; ++b)
                if (tab (b).contains (e.getPosition()) && onSelect)
                    onSelect (b);
        }

    private:
        juce::Rectangle<int> tab (int b) const
        {
            const int gap = 6;
            const int w = (getWidth() - gap * (bandCount - 1)) / bandCount;
            return { b * (w + gap), 0, w, getHeight() };
        }
    };

    /** The response curve, with a node per band to drag (frequency and gain), scroll (Q) or
        double-click (back to 0 dB). */
    class EqDisplay final : public juce::Component
    {
    public:
        EqDisplay (EffectProcessor& p, GillFx* fx, std::function<float (const juce::String&)> getValue)
            : processor (p), shadow (fx), value (std::move (getValue))
        {
        }

        std::function<void (int)> onSelect;
        int selected = 2;

        float xFor (float hz) const { return plot().getX() + plot().getWidth() * std::log (hz / minHz) / std::log (maxHz / minHz); }
        float hzFor (float x) const { return minHz * std::pow (maxHz / minHz, (x - plot().getX()) / plot().getWidth()); }
        float yFor (float db) const { return plot().getCentreY() - db / rangeDb * plot().getHeight() * 0.5f; }
        float dbFor (float y) const { return (plot().getCentreY() - y) / (plot().getHeight() * 0.5f) * rangeDb; }

        juce::Point<float> node (int b) const
        {
            const float hz = value (id (b, "freq"));
            // A cut's node sits on the curve at its corner; a shelf or bell's at its gain.
            const float db = bands[b].cut ? juce::jlimit (-rangeDb, rangeDb, (float) gill_fx_response_db (shadow, hz)) : value (id (b, "gain"));
            return { xFor (hz), yFor (db) };
        }

        void paint (juce::Graphics& g) override
        {
            using namespace juce;
            const auto area = getLocalBounds().toFloat();
            draw::frame (g, area);
            const auto p = plot();

            // Grid: octaves-ish in frequency, 6 dB steps in gain.
            for (float hz : { 50.0f, 100.0f, 200.0f, 500.0f, 1000.0f, 2000.0f, 5000.0f, 10000.0f })
            {
                draw::gridLine (g, xFor (hz), p.getY(), xFor (hz), p.getBottom());
                const auto text = hz >= 1000.0f ? String (hz / 1000.0f, 0) + "k" : String ((int) hz);
                draw::label (g, text, { xFor (hz) - 20.0f, p.getBottom() + 2.0f, 40.0f, 14.0f }, Justification::centred);
            }

            for (float db : { -12.0f, -6.0f, 0.0f, 6.0f, 12.0f })
            {
                draw::gridLine (g, p.getX(), yFor (db), p.getRight(), yFor (db), db == 0.0f);
                draw::label (g, (db > 0 ? "+" : "") + String ((int) db), { area.getX() + 8.0f, yFor (db) - 7.0f, 28.0f, 14.0f }, Justification::centredLeft);
            }

            // The curve, from the effect itself, with a soft fill to the 0 dB line.
            Path curve, fill;
            const int points = 320;

            for (int i = 0; i <= points; ++i)
            {
                const float x = p.getX() + p.getWidth() * (float) i / points;
                const float db = jlimit (-rangeDb - 6.0f, rangeDb + 6.0f, (float) gill_fx_response_db (shadow, hzFor (x)));
                const float y = jlimit (p.getY() - 4.0f, p.getBottom() + 4.0f, yFor (db));

                if (i == 0)
                {
                    curve.startNewSubPath (x, y);
                    fill.startNewSubPath (x, yFor (0.0f));
                }
                else
                {
                    curve.lineTo (x, y);
                }

                fill.lineTo (x, y);
            }

            fill.lineTo (p.getRight(), yFor (0.0f));
            fill.closeSubPath();
            g.setColour (palette::accent.withAlpha (0.10f));
            g.fillPath (fill);
            g.setColour (palette::accent.withAlpha (0.25f));
            g.strokePath (curve, PathStrokeType (7.0f, PathStrokeType::curved, PathStrokeType::rounded));
            g.setColour (palette::accentBright);
            g.strokePath (curve, PathStrokeType (2.0f, PathStrokeType::curved, PathStrokeType::rounded));

            // Nodes: numbered, the selected one ringed; bands that are off are hollow.
            for (int b = 0; b < bandCount; ++b)
            {
                const auto c = node (b);
                const bool on = value (id (b, "on")) >= 0.5f;
                const bool active = b == selected;
                const float r = active ? 9.0f : 7.5f;

                if (active)
                {
                    g.setColour (palette::accent.withAlpha (0.25f));
                    g.fillEllipse (Rectangle<float> (r * 3.2f, r * 3.2f).withCentre (c));
                }

                g.setColour (on ? (active ? palette::accentBright : palette::accent) : palette::background);
                g.fillEllipse (Rectangle<float> (r * 2.0f, r * 2.0f).withCentre (c));
                g.setColour (on ? palette::background : palette::textDim);
                g.drawEllipse (Rectangle<float> (r * 2.0f, r * 2.0f).withCentre (c), on ? 1.5f : 1.2f);
                g.setColour (on ? palette::background : palette::textDim);
                g.setFont (monoFont (9.5f, true));
                g.drawText (String (b + 1), Rectangle<float> (r * 2.0f, r * 2.0f).withCentre (c), Justification::centred);
            }
        }

        void mouseDown (const juce::MouseEvent& e) override
        {
            dragging = nearest (e.position);

            if (dragging >= 0)
            {
                select (dragging);
                beginGesture (processor, id (dragging, "freq"));

                if (! bands[dragging].cut)
                    beginGesture (processor, id (dragging, "gain"));
            }
        }

        void mouseDrag (const juce::MouseEvent& e) override
        {
            if (dragging < 0)
                return;

            const auto p = plot();
            setParameter (processor, id (dragging, "freq"), hzFor (juce::jlimit (p.getX(), p.getRight(), e.position.x)));

            if (! bands[dragging].cut)
                setParameter (processor, id (dragging, "gain"), juce::jlimit (-rangeDb, rangeDb, dbFor (e.position.y)));
        }

        void mouseUp (const juce::MouseEvent&) override
        {
            if (dragging >= 0)
            {
                endGesture (processor, id (dragging, "freq"));

                if (! bands[dragging].cut)
                    endGesture (processor, id (dragging, "gain"));
            }

            dragging = -1;
        }

        void mouseDoubleClick (const juce::MouseEvent& e) override
        {
            if (const int b = nearest (e.position); b >= 0 && ! bands[b].cut)
            {
                beginGesture (processor, id (b, "gain"));
                setParameter (processor, id (b, "gain"), 0.0f);
                endGesture (processor, id (b, "gain"));
            }
        }

        void mouseWheelMove (const juce::MouseEvent& e, const juce::MouseWheelDetails& wheel) override
        {
            const int b = nearest (e.position) >= 0 ? nearest (e.position) : selected;

            if (bands[b].cut)
                return;

            const float q = value (id (b, "q")) * std::pow (1.25f, wheel.deltaY * 4.0f);
            beginGesture (processor, id (b, "q"));
            setParameter (processor, id (b, "q"), q);
            endGesture (processor, id (b, "q"));
        }

        void mouseMove (const juce::MouseEvent& e) override
        {
            setMouseCursor (nearest (e.position) >= 0 ? juce::MouseCursor::PointingHandCursor : juce::MouseCursor::NormalCursor);
        }

    private:
        juce::Rectangle<float> plot() const { return getLocalBounds().toFloat().reduced (40.0f, 18.0f).withTrimmedBottom (4.0f); }

        int nearest (juce::Point<float> at) const
        {
            int best = -1;
            float bestDistance = 16.0f;

            // Last drawn wins when nodes overlap.
            for (int b = bandCount - 1; b >= 0; --b)
            {
                const float d = node (b).getDistanceFrom (at);

                if (d < bestDistance)
                {
                    best = b;
                    bestDistance = d;
                }
            }

            return best;
        }

        void select (int b)
        {
            if (onSelect)
                onSelect (b);
        }

        EffectProcessor& processor;
        GillFx* shadow;
        std::function<float (const juce::String&)> value;
        int dragging = -1;
    };

    class EqView final : public EffectView
    {
    public:
        explicit EqView (EffectProcessor& p)
            : EffectView (p, width, 556), display (p, shadow.get(), [this] (const juce::String& i) { return value (i); })
        {
            addAndMakeVisible (display);
            addAndMakeVisible (tabs);
            display.onSelect = tabs.onSelect = [this] (int b) { select (b); };
            tabs.isOn = [this] (int b) { return value (id (b, "on")) >= 0.5f; };

            for (int b = 0; b < bandCount; ++b)
            {
                auto& controls = bandControls[(size_t) b];
                controls.on = &addChips (id (b, "on"), { "On" });
                controls.freq = &addKnob (id (b, "freq"), "Frequency");

                if (bands[b].cut)
                {
                    controls.slope = &addChips (id (b, "slope"), { "12 dB", "24 dB", "48 dB" });
                }
                else
                {
                    controls.gain = &addKnob (id (b, "gain"), "Gain");
                    controls.q = &addKnob (id (b, "q"), "Q");
                }
            }

            output = &addKnob ("output", "Output");
            select (2);
        }

        void resized() override
        {
            EffectView::resized();
            display.setBounds (margin, contentTop, width - 2 * margin, 250);
            tabs.setBounds (margin, 372, width - 2 * margin, 28);

            const int rowY = 424;

            for (auto& controls : bandControls)
            {
                controls.on->setBounds (margin + 8, rowY + 42, controls.on->idealWidth(), 28);
                std::vector<Knob*> row { controls.freq };

                if (controls.gain != nullptr)
                    row.push_back (controls.gain);

                if (controls.q != nullptr)
                    row.push_back (controls.q);

                // Knobs from the left, after the On chip; a cut's slope chips take the second place.
                int x = margin + 110;

                for (auto* knob : row)
                {
                    knob->setBounds (x, rowY, 80, 104);
                    x += 112;
                }

                if (controls.slope != nullptr)
                    controls.slope->setBounds (x + 8, rowY + 42, controls.slope->idealWidth(), 28);
            }

            output->setBounds (width - margin - 90, rowY, 80, 104);
        }

        void paint (juce::Graphics& g) override
        {
            EffectView::paint (g);
            // A thin line sets the output apart from the band's controls.
            g.setColour (palette::line);
            g.fillRect (juce::Rectangle<float> ((float) width - margin - 112.0f, 434.0f, 1.0f, 84.0f));
        }

    private:
        struct Controls
        {
            ChipGroup* on = nullptr;
            Knob* freq = nullptr;
            Knob* gain = nullptr;
            Knob* q = nullptr;
            ChipGroup* slope = nullptr;
        };

        void select (int b)
        {
            tabs.selected = display.selected = b;

            for (int i = 0; i < bandCount; ++i)
            {
                auto& c = bandControls[(size_t) i];
                const bool show = i == b;

                for (juce::Component* control : { (juce::Component*) c.on, (juce::Component*) c.freq, (juce::Component*) c.gain, (juce::Component*) c.q,
                                                  (juce::Component*) c.slope })
                    if (control != nullptr)
                        control->setVisible (show);
            }

            tabs.repaint();
            display.repaint();
        }

        void update() override
        {
            float sum = 0.0f;

            for (int i = 0; i < gill_param_count (processor.kind); ++i)
                sum += (float) (i + 1) * 1.37f * value (paramId (processor.kind, i));

            if (sum != lastSum)
            {
                lastSum = sum;
                display.repaint();
                tabs.repaint();
            }
        }

        float lastSum = -1.0f;

        EqDisplay display;
        BandTabs tabs;
        std::array<Controls, bandCount> bandControls;
        Knob* output = nullptr;
    };
} // namespace

std::unique_ptr<EffectView> makeEqView (EffectProcessor& p)
{
    return std::make_unique<EqView> (p);
}

//==============================================================================
// Gill-Compressor

namespace
{
    /** A vertical meter: `fromTop` fills down from the top (gain reduction), otherwise up. */
    void verticalMeter (juce::Graphics& g, juce::Rectangle<float> bar, float fraction, bool fromTop, juce::Colour colour, const juce::String& caption)
    {
        g.setColour (palette::line);
        g.fillRoundedRectangle (bar, 3.0f);
        fraction = juce::jlimit (0.0f, 1.0f, fraction);

        if (fraction > 0.0f)
        {
            const float h = bar.getHeight() * fraction;
            const auto filled = fromTop ? bar.withHeight (h) : bar.withTop (bar.getBottom() - h);
            g.setColour (colour);
            g.fillRoundedRectangle (filled, 3.0f);
        }

        draw::label (g, caption, { bar.getCentreX() - 30.0f, bar.getBottom() + 6.0f, 60.0f, 14.0f }, juce::Justification::centred, palette::textDim);
    }

    class CompressorView final : public EffectView
    {
    public:
        explicit CompressorView (EffectProcessor& p) : EffectView (p, width, 516)
        {
            detector = &addChips ("detector");

            for (auto* id : { "threshold", "ratio", "knee", "attack", "release", "makeup", "mix" })
                row.push_back (&addKnob (id));
        }

        void resized() override
        {
            EffectView::resized();
            detector->setBounds (452, contentTop + 198, detector->idealWidth(), 28);
            layoutRow (row, 384, 92, width);
        }

        void paint (juce::Graphics& g) override
        {
            using namespace juce;
            EffectView::paint (g);

            // Transfer curve: input level across, output level up, -60..0 dB.
            const auto graph = Rectangle<float> ((float) margin, (float) contentTop, 250.0f, 250.0f);
            draw::frame (g, graph);
            const auto p = graph.reduced (22.0f);
            auto toX = [&] (float db) { return p.getX() + (db + 60.0f) / 60.0f * p.getWidth(); };
            auto toY = [&] (float db) { return p.getBottom() - (db + 60.0f) / 60.0f * p.getHeight(); };

            for (float db = -48.0f; db <= -12.0f; db += 12.0f)
            {
                draw::gridLine (g, toX (db), p.getY(), toX (db), p.getBottom());
                draw::gridLine (g, p.getX(), toY (db), p.getRight(), toY (db));
            }

            g.setColour (palette::lineBright);
            g.drawLine (toX (-60.0f), toY (-60.0f), toX (0.0f), toY (0.0f), 1.0f);

            const float threshold = value ("threshold"), ratio = value ("ratio"), knee = value ("knee");
            Path curve;

            for (int i = 0; i <= 120; ++i)
            {
                const float in = -60.0f + 60.0f * (float) i / 120.0f;
                const float out = gill_compressor_curve (in, threshold, ratio, knee);
                const auto point = Point<float> (toX (in), jlimit (p.getY(), p.getBottom(), toY (out)));
                i == 0 ? curve.startNewSubPath (point) : curve.lineTo (point);
            }

            g.setColour (palette::accent.withAlpha (0.25f));
            g.strokePath (curve, PathStrokeType (7.0f, PathStrokeType::curved, PathStrokeType::rounded));
            g.setColour (palette::accentBright);
            g.strokePath (curve, PathStrokeType (2.0f, PathStrokeType::curved, PathStrokeType::rounded));

            // The threshold, and where the signal is right now.
            g.setColour (palette::textFaint);
            const float tx = toX (threshold);
            for (float y = p.getY(); y < p.getBottom(); y += 6.0f)
                g.drawLine (tx, y, tx, jmin (y + 3.0f, p.getBottom()), 1.0f);

            if (input.shown > -60.0f)
            {
                const float in = jmin (0.0f, input.shown);
                const auto dot = Point<float> (toX (in), toY (gill_compressor_curve (in, threshold, ratio, knee)));
                g.setColour (palette::accent.withAlpha (0.3f));
                g.fillEllipse (Rectangle<float> (18.0f, 18.0f).withCentre (dot));
                g.setColour (palette::text);
                g.fillEllipse (Rectangle<float> (8.0f, 8.0f).withCentre (dot));
            }

            draw::label (g, "IN", { p.getRight() - 30.0f, p.getBottom() + 4.0f, 30.0f, 12.0f }, Justification::centredRight);
            draw::label (g, "OUT", { graph.getX() + 4.0f, p.getY() - 16.0f, 40.0f, 12.0f }, Justification::centredLeft);

            // Meters: input, gain reduction (down from the top), output.
            const float meterTop = (float) contentTop + 8.0f, meterHeight = 214.0f;
            auto level = [] (float db) { return (db + 60.0f) / 60.0f; };
            verticalMeter (g, { 318.0f, meterTop, 14.0f, meterHeight }, level (input.shown), false, palette::input, "IN");
            verticalMeter (g, { 358.0f, meterTop, 14.0f, meterHeight }, reduction.shown / 24.0f, true, palette::accent, "GR");
            verticalMeter (g, { 398.0f, meterTop, 14.0f, meterHeight }, level (output.shown), false, palette::text.withAlpha (0.8f), "OUT");

            const auto big = Rectangle<float> (452.0f, (float) contentTop + 6.0f, 236.0f, 64.0f);
            draw::readout (g, "Gain reduction", draw::db (-reduction.shown), big, reduction.shown > 0.05f ? palette::accentBright : palette::text);
            draw::readout (g, "Threshold", draw::db (threshold), big.translated (0.0f, 84.0f), palette::text);
            draw::label (g, "DETECTOR", { 452.0f, (float) contentTop + 178.0f, 120.0f, 14.0f }, Justification::centredLeft, palette::textDim);
        }

    private:
        void update() override
        {
            reduction.update (processor.meter (0) > 0.0f ? processor.meter (0) : 0.0f, 0.4f);

            // The gain reduction meter falls back to 0 like the others.
            if (processor.meter (0) <= 0.0f)
                reduction.shown = juce::jmax (0.0f, reduction.shown - 0.4f);

            input.update (processor.meter (1));
            output.update (processor.meter (2));

            if (watch.changed ({ input.shown, output.shown, reduction.shown, value ("threshold"), value ("ratio"), value ("knee") }))
                repaint (0, contentTop, width, 260);
        }

        std::vector<Knob*> row;
        ChipGroup* detector = nullptr;
        ChangeWatch watch;
        Ballistic input, output;
        Ballistic reduction { 0.0f };
    };
} // namespace

std::unique_ptr<EffectView> makeCompressorView (EffectProcessor& p)
{
    return std::make_unique<CompressorView> (p);
}

//==============================================================================
// Gill-Limiter

namespace
{
    class LimiterView final : public EffectView
    {
    public:
        explicit LimiterView (EffectProcessor& p) : EffectView (p, width, 500)
        {
            ceiling = &addKnob ("ceiling");
            gain = &addKnob ("gain", "Gain", true);
            release = &addKnob ("release");
            gain->slider.getProperties().set ("startLabel", "0");
            gain->slider.getProperties().set ("endLabel", "+24");
        }

        void resized() override
        {
            EffectView::resized();
            gain->setBounds (width / 2 - 90, 284, 180, 196);
            ceiling->setBounds (width / 2 - 250, 330, 80, 104);
            release->setBounds (width / 2 + 170, 330, 80, 104);
        }

        void paint (juce::Graphics& g) override
        {
            using namespace juce;
            EffectView::paint (g);
            const auto area = Rectangle<float> ((float) margin, (float) contentTop, (float) (width - 2 * margin), 156.0f);
            draw::frame (g, area);

            // Three horizontal meters on one dB scale (-36..0 dBFS); gain reduction runs right to left.
            const float left = area.getX() + 92.0f, right = area.getRight() - 120.0f;
            auto toX = [&] (float db) { return left + (jlimit (-36.0f, 0.0f, db) + 36.0f) / 36.0f * (right - left); };
            const float ceilingDb = value ("ceiling");

            auto bar = [&] (int row, const String& caption, float fromX, float toXPosition, Colour colour, const String& text)
            {
                const float y = area.getY() + 30.0f + row * 40.0f;
                draw::label (g, caption, { area.getX() + 22.0f, y - 6.0f, 60.0f, 14.0f }, Justification::centredLeft, palette::textDim);
                g.setColour (palette::line);
                g.fillRoundedRectangle ({ left, y - 4.0f, right - left, 8.0f }, 4.0f);

                if (toXPosition > fromX + 0.5f)
                {
                    g.setColour (colour);
                    g.fillRoundedRectangle ({ fromX, y - 4.0f, toXPosition - fromX, 8.0f }, 4.0f);
                }

                g.setColour (palette::text);
                g.setFont (sansFont (15.0f, Weight::medium));
                g.drawText (text, Rectangle<float> (right + 12.0f, y - 10.0f, 96.0f, 20.0f), Justification::centredRight);
            };

            const float reductionStart = right - jlimit (0.0f, 1.0f, reduction.shown / 24.0f) * (right - left);
            const auto dash = String::fromUTF8 ("\xe2\x80\x93");
            bar (0, "IN", left, input.shown > -120.0f ? toX (input.shown) : left, palette::input, input.shown > -100.0f ? draw::db (input.shown) : dash);
            bar (1, "GR", reductionStart, right, palette::accent, draw::db (-reduction.shown));
            bar (2, "OUT", left, output.shown > -120.0f ? toX (output.shown) : left, palette::text.withAlpha (0.85f),
                 output.shown > -100.0f ? draw::db (output.shown) : dash);

            // The ceiling, across the input and output rows.
            const float cx = toX (ceilingDb);
            g.setColour (palette::accentBright);
            g.fillRect (Rectangle<float> (cx - 1.0f, area.getY() + 14.0f, 2.0f, 116.0f));
            draw::label (g, "CEILING", { cx - 40.0f, area.getBottom() - 22.0f, 80.0f, 14.0f }, Justification::centred, palette::accentBright);

            for (float db : { -30.0f, -24.0f, -18.0f, -12.0f, -6.0f })
                draw::label (g, String ((int) db), { toX (db) - 16.0f, area.getY() + 2.0f, 32.0f, 12.0f }, Justification::centred);
        }

    private:
        void update() override
        {
            input.update (processor.meter (1));
            output.update (processor.meter (2));
            reduction.shown = processor.meter (0) > reduction.shown ? processor.meter (0) : juce::jmax (0.0f, reduction.shown - 0.3f);

            if (watch.changed ({ input.shown, output.shown, reduction.shown, value ("ceiling") }))
                repaint (0, contentTop, width, 160);
        }

        Knob *gain = nullptr, *ceiling = nullptr, *release = nullptr;
        ChangeWatch watch;
        Ballistic input, output;
        Ballistic reduction { 0.0f };
    };
} // namespace

std::unique_ptr<EffectView> makeLimiterView (EffectProcessor& p)
{
    return std::make_unique<LimiterView> (p);
}

//==============================================================================
// Gill-Saturator

namespace
{
    const char* typeNotes[] = { "Smooth and symmetric: odd harmonics, like tape pushed hard.",
                                "Lopsided like a tube stage: even harmonics, warm and thick.",
                                "Clipped flat at the top: bright, aggressive edge." };

    class SaturatorView final : public EffectView
    {
    public:
        explicit SaturatorView (EffectProcessor& p) : EffectView (p, width, 516)
        {
            type = &addChips ("type");
            drive = &addKnob ("drive", "Drive", true);
            drive->slider.getProperties().set ("startLabel", "0");
            drive->slider.getProperties().set ("endLabel", "+36");

            for (auto* id : { "tone", "output", "mix" })
                row.push_back (&addKnob (id));
        }

        void resized() override
        {
            EffectView::resized();
            type->setBounds (302, contentTop + 20, type->idealWidth(), 28);
            drive->setBounds (width - margin - 200, contentTop + 8, 180, 196);
            layoutRow (row, 384, 120, width);
        }

        void paint (juce::Graphics& g) override
        {
            using namespace juce;
            EffectView::paint (g);

            // The curve the sound is bent through at this drive: input across, output up.
            const auto graph = Rectangle<float> ((float) margin, (float) contentTop, 250.0f, 250.0f);
            draw::frame (g, graph);
            const auto p = graph.reduced (24.0f);
            draw::gridLine (g, p.getCentreX(), p.getY(), p.getCentreX(), p.getBottom(), true);
            draw::gridLine (g, p.getX(), p.getCentreY(), p.getRight(), p.getCentreY(), true);
            g.setColour (palette::lineBright);
            g.drawLine (p.getX(), p.getBottom(), p.getRight(), p.getY(), 1.0f);

            const int kind = roundToInt (value ("type"));
            const float driveGain = Decibels::decibelsToGain (value ("drive"));
            Path curve;

            for (int i = 0; i <= 200; ++i)
            {
                const float x = -1.0f + 2.0f * (float) i / 200.0f;
                const float y = gill_saturator_curve (kind, x * driveGain);
                const auto point = Point<float> (p.getX() + (x + 1.0f) * 0.5f * p.getWidth(), p.getCentreY() - y * 0.5f * p.getHeight());
                i == 0 ? curve.startNewSubPath (point) : curve.lineTo (point);
            }

            g.setColour (palette::accent.withAlpha (0.25f));
            g.strokePath (curve, PathStrokeType (7.0f, PathStrokeType::curved, PathStrokeType::rounded));
            g.setColour (palette::accentBright);
            g.strokePath (curve, PathStrokeType (2.0f, PathStrokeType::curved, PathStrokeType::rounded));
            draw::label (g, "IN", { p.getRight() - 30.0f, p.getBottom() + 4.0f, 30.0f, 12.0f }, Justification::centredRight);
            draw::label (g, "OUT", { graph.getX() + 6.0f, p.getY() - 16.0f, 40.0f, 12.0f }, Justification::centredLeft);

            g.setColour (palette::textDim);
            g.setFont (sansFont (14.0f));
            g.drawFittedText (typeNotes[jlimit (0, 2, kind)], 302, contentTop + 64, 196, 60, Justification::topLeft, 3);
            draw::label (g, String::fromUTF8 ("4\xc3\x97 OVERSAMPLED"), { 302.0f, (float) contentTop + 220.0f, 200.0f, 14.0f }, Justification::centredLeft);
        }

    private:
        void update() override
        {
            if (watch.changed ({ value ("type"), value ("drive") }))
                repaint (0, contentTop, width, 260);
        }

        ChangeWatch watch;
        ChipGroup* type = nullptr;
        Knob* drive = nullptr;
        std::vector<Knob*> row;
    };
} // namespace

std::unique_ptr<EffectView> makeSaturatorView (EffectProcessor& p)
{
    return std::make_unique<SaturatorView> (p);
}
} // namespace gill
