#include "EffectView.h"

namespace gill
{
namespace
{
    const juce::Identifier uiScaleProperty ("uiScale");
    constexpr int headerY = 26, headerHeight = 36, dividerY = 86;
    constexpr int captionHeight = 14;

    juce::RangedAudioParameter& parameter (EffectProcessor& p, const juce::String& id)
    {
        auto* parameter = p.apvts.getParameter (id);
        jassert (parameter != nullptr); // an id that isn't in the effect's table
        return *parameter;
    }
} // namespace

//==============================================================================
Knob::Knob (EffectProcessor& p, const juce::String& parameterId, const juce::String& text, bool isHero)
    : index (paramIndex (p.kind, parameterId)), caption (text), hero (isHero)
{
    const auto info = paramInfo (p.kind, index);
    const auto name = paramName (p.kind, index);

    if (caption.isEmpty())
        caption = name;

    slider.setTitle (name);
    slider.setSliderStyle (juce::Slider::RotaryHorizontalVerticalDrag);
    slider.setTextBoxStyle (juce::Slider::NoTextBox, false, 0, 0);
    slider.setRotaryParameters (juce::MathConstants<float>::pi * 1.25f, juce::MathConstants<float>::pi * 2.75f, true);
    slider.setMouseDragSensitivity (240);
    slider.setWantsKeyboardFocus (true);
    slider.getProperties().set ("hero", hero);
    // Ranges that go both ways (gains, tone, offset) light up from zero.
    if (info.min < 0.0f && info.max > 0.0f)
        slider.getProperties().set ("origin", gill_param_to_normalized (p.kind, index, 0.0f));
    slider.setTooltip (name + ". Drag to change, Shift for fine steps, double-click to reset.");
    addAndMakeVisible (slider);

    attachment = std::make_unique<juce::AudioProcessorValueTreeState::SliderAttachment> (p.apvts, parameterId, slider);
    slider.setDoubleClickReturnValue (true, info.default_value);
}

void Knob::paint (juce::Graphics& g)
{
    g.setColour (palette::textDim);
    g.setFont (captionFont());
    g.drawText (caption.toUpperCase(), getLocalBounds().removeFromTop (captionHeight).expanded (12, 0), juce::Justification::centred);
}

void Knob::resized()
{
    slider.setBounds (getLocalBounds().withTrimmedTop (captionHeight + (hero ? 8 : 4)));
}

//==============================================================================
ChipGroup::ChipGroup (EffectProcessor& p, const juce::String& parameterId, juce::StringArray customLabels)
{
    auto& param = parameter (p, parameterId);
    const int index = paramIndex (p.kind, parameterId);
    toggle = paramInfo (p.kind, index).unit == GILL_UNIT_TOGGLE;
    labels = ! customLabels.isEmpty() ? customLabels : (toggle ? juce::StringArray { paramName (p.kind, index) } : choices (p.kind, index));
    setTitle (paramName (p.kind, index));

    attachment = std::make_unique<juce::ParameterAttachment> (
        param,
        [this] (float newValue)
        {
            value = juce::roundToInt (newValue);
            repaint();

            if (onChange)
                onChange();
        });
    attachment->sendInitialUpdate();
}

int ChipGroup::idealWidth() const
{
    int width = 0;

    for (const auto& label : labels)
        width += (int) std::ceil (juce::GlyphArrangement::getStringWidth (captionFont (10.5f), label.toUpperCase())) + 22 + 6;

    return width - 6;
}

void ChipGroup::resized()
{
    chips.clear();
    int x = 0;

    for (const auto& label : labels)
    {
        const int w = (int) std::ceil (juce::GlyphArrangement::getStringWidth (captionFont (10.5f), label.toUpperCase())) + 22;
        chips.push_back ({ x, 0, w, getHeight() });
        x += w + 6;
    }
}

int ChipGroup::chipAt (juce::Point<int> point) const
{
    for (size_t i = 0; i < chips.size(); ++i)
        if (chips[i].contains (point))
            return (int) i;

    return -1;
}

void ChipGroup::paint (juce::Graphics& g)
{
    for (size_t i = 0; i < chips.size(); ++i)
    {
        const bool on = toggle ? value != 0 : (int) i == value;
        const bool hover = (int) i == hovered;
        const auto r = chips[i].toFloat().reduced (0.5f);
        g.setColour (on ? palette::accentDeep : (hover ? palette::raised : palette::panel));
        g.fillRoundedRectangle (r, 6.0f);
        g.setColour (on ? palette::accent : (hover ? palette::lineBright.brighter (0.25f) : palette::lineBright));
        g.drawRoundedRectangle (r, 6.0f, 1.0f);
        g.setColour (on ? palette::accentBright : (hover ? palette::text : palette::textDim));
        g.setFont (monoFont (10.5f, true).withExtraKerningFactor (0.06f));
        g.drawText (labels[(int) i].toUpperCase(), chips[i], juce::Justification::centred);
    }
}

void ChipGroup::mouseUp (const juce::MouseEvent& e)
{
    const int chip = chipAt (e.getPosition());

    if (chip < 0 || ! e.mouseWasClicked())
        return;

    if (toggle)
        attachment->setValueAsCompleteGesture (value != 0 ? 0.0f : 1.0f);
    else if (chip != value)
        attachment->setValueAsCompleteGesture ((float) chip);
}

void ChipGroup::mouseMove (const juce::MouseEvent& e)
{
    if (const int chip = chipAt (e.getPosition()); chip != hovered)
    {
        hovered = chip;
        repaint();
    }
}

void ChipGroup::mouseExit (const juce::MouseEvent&)
{
    hovered = -1;
    repaint();
}

void ChipButton::paintButton (juce::Graphics& g, bool highlighted, bool down)
{
    const auto r = getLocalBounds().toFloat().reduced (0.5f);
    g.setColour (down ? palette::accentDeep : (highlighted ? palette::raised : palette::panel));
    g.fillRoundedRectangle (r, 6.0f);
    g.setColour (highlighted ? palette::accent.withAlpha (0.8f) : palette::lineBright);
    g.drawRoundedRectangle (r, 6.0f, 1.0f);
    g.setColour (highlighted ? palette::text : palette::textDim);
    g.setFont (monoFont (10.5f, true).withExtraKerningFactor (0.06f));
    g.drawText (getButtonText().toUpperCase(), getLocalBounds(), juce::Justification::centred);
}

//==============================================================================
EffectView::EffectView (EffectProcessor& p, int width, int height)
    : processor (p), shadow (p.kind), presetBar (p.presets)
{
    setOpaque (true);
    addAndMakeVisible (presetBar);
    setSize (width, height);
    startTimerHz (30);
}

EffectView::~EffectView()
{
    stopTimer();
}

Knob& EffectView::addKnob (const juce::String& parameterId, const juce::String& caption, bool hero)
{
    knobs.push_back (std::make_unique<Knob> (processor, parameterId, caption, hero));
    addAndMakeVisible (*knobs.back());
    return *knobs.back();
}

ChipGroup& EffectView::addChips (const juce::String& parameterId, juce::StringArray labels)
{
    chipGroups.push_back (std::make_unique<ChipGroup> (processor, parameterId, std::move (labels)));
    addAndMakeVisible (*chipGroups.back());
    return *chipGroups.back();
}

void EffectView::layoutRow (const std::vector<Knob*>& row, int y, int cell, int width, int height)
{
    int x = (width - (int) row.size() * cell) / 2;

    const int knobWidth = juce::jmin (80, cell);

    for (auto* knob : row)
    {
        knob->setBounds (x + (cell - knobWidth) / 2, y, knobWidth, height);
        x += cell;
    }
}

float EffectView::value (const juce::String& parameterId) const
{
    if (auto* raw = processor.apvts.getRawParameterValue (parameterId))
        return raw->load();

    return 0.0f;
}

void EffectView::drawCaption (juce::Graphics& g, const juce::String& text, juce::Rectangle<int> area, juce::Justification justification)
{
    g.setColour (palette::textDim);
    g.setFont (captionFont());
    g.drawText (text.toUpperCase(), area, justification);
}

void EffectView::refresh()
{
    // The shadow mirrors the settings (it's cheap: it never processes sound).
    for (int i = 0; i < gill_param_count (processor.kind); ++i)
        gill_fx_set_param (shadow.get(), i, value (paramId (processor.kind, i)));

    gill_fx_set_tempo (shadow.get(), processor.tempo());

    if (--presetCountdown <= 0)
    {
        presetCountdown = 8;
        presetBar.refresh();
    }

    update();
}

void EffectView::resized()
{
    presetBar.setBounds (getWidth() - margin - 300, headerY, 300, headerHeight);
}

void EffectView::paint (juce::Graphics& g)
{
    using namespace juce;
    g.fillAll (palette::background);

    // Wordmark: GILL in blue, the rest in white, then the version in mono.
    const auto name = kindName (processor.kind);
    const auto font = sansFont (22.0f, Weight::semibold).withExtraKerningFactor (0.1f);
    AttributedString wordmark;
    wordmark.append ("GILL", font, palette::accent);
    wordmark.append (name.fromFirstOccurrenceOf ("Gill", false, false).toUpperCase(), font, palette::text);
    wordmark.setJustification (Justification::centredLeft);
    wordmark.draw (g, Rectangle<float> ((float) margin, (float) headerY, 320.0f, (float) headerHeight));

    const float width = GlyphArrangement::getStringWidth (font, name.toUpperCase());
    g.setColour (palette::textFaint);
    g.setFont (captionFont (10.5f));
    g.drawText ("v" GILL_PLUGINS_VERSION, Rectangle<float> ((float) margin + width + 12.0f, (float) headerY + 2.0f, 60.0f, (float) headerHeight),
                Justification::centredLeft);

    g.setColour (palette::line);
    g.fillRect (Rectangle<float> ((float) margin, (float) dividerY, (float) (getWidth() - 2 * margin), 1.0f));
}

//==============================================================================
EffectEditor::EffectEditor (EffectProcessor& p)
    : AudioProcessorEditor (p), effect (p), view (createView (p))
{
    baseWidth = view->getWidth();
    baseHeight = view->getHeight();
    const auto scale = juce::jlimit (0.8, 1.5, (double) effect.apvts.state.getProperty (uiScaleProperty, 1.0));

    setLookAndFeel (&lookAndFeel);
    addAndMakeVisible (*view);
    setResizable (true, true);
    setResizeLimits (juce::roundToInt (baseWidth * 0.8), juce::roundToInt (baseHeight * 0.8), juce::roundToInt (baseWidth * 1.5),
                     juce::roundToInt (baseHeight * 1.5));
    getConstrainer()->setFixedAspectRatio ((double) baseWidth / baseHeight);
    setSize (juce::roundToInt (baseWidth * scale), juce::roundToInt (baseHeight * scale));
    rememberSize = true;
}

EffectEditor::~EffectEditor()
{
    setLookAndFeel (nullptr);
}

void EffectEditor::paint (juce::Graphics& g)
{
    g.fillAll (palette::background);
}

void EffectEditor::resized()
{
    const float scale = (float) getWidth() / (float) baseWidth;
    view->setBounds (0, 0, baseWidth, baseHeight);
    view->setTransform (juce::AffineTransform::scale (scale));

    if (rememberSize)
        effect.apvts.state.setProperty (uiScaleProperty, scale, nullptr);
}

juce::AudioProcessorEditor* EffectProcessor::createEditor()
{
    return new EffectEditor (*this);
}
} // namespace gill
