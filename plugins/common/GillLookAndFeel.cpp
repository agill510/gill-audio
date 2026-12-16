#include "GillLookAndFeel.h"
#include "GillFonts.h"

namespace gill
{
namespace
{
    juce::Typeface::Ptr loadTypeface (const char* data, int size)
    {
        return juce::Typeface::createSystemTypefaceFor (data, (size_t) size);
    }

    const juce::Typeface::Ptr& sansTypeface (Weight weight)
    {
        static const juce::Typeface::Ptr faces[] = {
            loadTypeface (GillFonts::IBMPlexSansLight_ttf, GillFonts::IBMPlexSansLight_ttfSize),
            loadTypeface (GillFonts::IBMPlexSansRegular_ttf, GillFonts::IBMPlexSansRegular_ttfSize),
            loadTypeface (GillFonts::IBMPlexSansMedium_ttf, GillFonts::IBMPlexSansMedium_ttfSize),
            loadTypeface (GillFonts::IBMPlexSansSemiBold_ttf, GillFonts::IBMPlexSansSemiBold_ttfSize),
        };
        return faces[(int) weight];
    }

    const juce::Typeface::Ptr& monoTypeface (bool medium)
    {
        static const juce::Typeface::Ptr regular = loadTypeface (GillFonts::IBMPlexMonoRegular_ttf, GillFonts::IBMPlexMonoRegular_ttfSize);
        static const juce::Typeface::Ptr bold = loadTypeface (GillFonts::IBMPlexMonoMedium_ttf, GillFonts::IBMPlexMonoMedium_ttfSize);
        return medium ? bold : regular;
    }
} // namespace

juce::Font sansFont (float height, Weight weight)
{
    return juce::Font (juce::FontOptions().withTypeface (sansTypeface (weight)).withHeight (height));
}

juce::Font monoFont (float height, bool medium)
{
    return juce::Font (juce::FontOptions().withTypeface (monoTypeface (medium)).withHeight (height));
}

juce::Font captionFont (float height)
{
    return monoFont (height).withExtraKerningFactor (0.08f);
}

void drawFocusRing (juce::Graphics& g, juce::Rectangle<float> bounds, float radius)
{
    g.setColour (palette::accent.withAlpha (0.8f));
    g.drawRoundedRectangle (bounds.reduced (1.0f), radius, 1.5f);
}

//==============================================================================
GillLookAndFeel::GillLookAndFeel()
{
    using namespace juce;

    setDefaultSansSerifTypeface (sansTypeface (Weight::regular));

    setColour (ResizableWindow::backgroundColourId, palette::background);
    setColour (ComboBox::textColourId, palette::text);
    setColour (ComboBox::backgroundColourId, palette::panel);
    setColour (ComboBox::outlineColourId, palette::lineBright);
    setColour (ComboBox::arrowColourId, palette::textDim);
    setColour (PopupMenu::backgroundColourId, palette::raised);
    setColour (PopupMenu::textColourId, palette::text);
    setColour (PopupMenu::headerTextColourId, palette::textDim);
    setColour (PopupMenu::highlightedBackgroundColourId, palette::accentDeep);
    setColour (PopupMenu::highlightedTextColourId, palette::text);
    setColour (Slider::textBoxTextColourId, palette::text);
    setColour (TooltipWindow::textColourId, palette::text);
    setColour (TextButton::textColourOffId, palette::text);
    setColour (TextButton::textColourOnId, palette::text);
    setColour (Label::textColourId, palette::text);
    setColour (Label::textWhenEditingColourId, palette::text);
    setColour (TextEditor::textColourId, palette::text);
    setColour (TextEditor::highlightColourId, palette::accent.withAlpha (0.35f));
    setColour (TextEditor::highlightedTextColourId, palette::text);
    setColour (CaretComponent::caretColourId, palette::accentBright);
}

void GillLookAndFeel::drawRotarySlider (juce::Graphics& g, int x, int y, int width, int height, float sliderPos,
                                        float startAngle, float endAngle, juce::Slider& slider)
{
    const auto bounds = juce::Rectangle<int> (x, y, width, height).toFloat();

    if ((bool) slider.getProperties()["hero"])
        drawHeroKnob (g, bounds, sliderPos, startAngle, endAngle, slider);
    else
        drawSmallKnob (g, bounds, sliderPos, startAngle, endAngle, slider);
}

namespace
{
    /** The track, then the value arc in blue with a faint glow under it. */
    void drawValueArc (juce::Graphics& g, juce::Point<float> centre, float radius, float thickness, float startAngle, float endAngle,
                       float angle, float origin, bool enabled, bool emphasised)
    {
        using namespace juce;

        Path track;
        track.addCentredArc (centre.x, centre.y, radius, radius, 0.0f, startAngle, endAngle, true);
        g.setColour (emphasised ? palette::lineBright : palette::line);
        g.strokePath (track, PathStrokeType (thickness, PathStrokeType::curved, PathStrokeType::rounded));


        if (std::abs (angle - origin) < 0.01f || ! enabled)
            return;

        Path value;
        value.addCentredArc (centre.x, centre.y, radius, radius, 0.0f, jmin (origin, angle), jmax (origin, angle), true);
        g.setColour (palette::accent.withAlpha (emphasised ? 0.22f : 0.14f));
        g.strokePath (value, PathStrokeType (thickness * 3.2f, PathStrokeType::curved, PathStrokeType::rounded));
        g.setColour (emphasised ? palette::accentBright : palette::accent);
        g.strokePath (value, PathStrokeType (thickness, PathStrokeType::curved, PathStrokeType::rounded));
    }

    void drawKnobBody (juce::Graphics& g, juce::Point<float> centre, float radius, bool emphasised)
    {
        using namespace juce;

        const auto body = Rectangle<float> (radius * 2.0f, radius * 2.0f).withCentre (centre);
        g.setGradientFill (ColourGradient (palette::raised, body.getX(), body.getY(), palette::panel, body.getX(), body.getBottom(), false));
        g.fillEllipse (body);
        g.setColour (emphasised ? palette::lineBright.brighter (0.25f) : palette::lineBright);
        g.drawEllipse (body.reduced (0.5f), 1.0f);
    }
} // namespace

void GillLookAndFeel::drawSmallKnob (juce::Graphics& g, juce::Rectangle<float> bounds, float sliderPos, float startAngle,
                                     float endAngle, juce::Slider& slider)
{
    using namespace juce;

    const bool enabled = slider.isEnabled();
    const bool emphasised = slider.isMouseOverOrDragging() && enabled;
    auto knobArea = bounds.withTrimmedBottom (22.0f);
    const float size = jmin (knobArea.getWidth(), knobArea.getHeight());
    const auto area = knobArea.withSizeKeepingCentre (size, size).reduced (4.0f);
    const auto centre = area.getCentre();
    const float radius = area.getWidth() * 0.5f;
    const float angle = startAngle + sliderPos * (endAngle - startAngle);

    // Ranges that cross zero light up from zero ("origin": its place along the knob, 0..1).
    const auto& originProperty = slider.getProperties()["origin"];
    const float origin = startAngle + (originProperty.isVoid() ? ((bool) slider.getProperties()["bipolar"] ? 0.5f : 0.0f) : (float) originProperty) * (endAngle - startAngle);
    drawValueArc (g, centre, radius - 2.0f, 2.5f, startAngle, endAngle, angle, origin, enabled, emphasised);

    if (slider.hasKeyboardFocus (false))
        drawFocusRing (g, area.expanded (3.0f), radius + 3.0f);

    const float bodyRadius = radius - 9.0f;
    drawKnobBody (g, centre, bodyRadius, emphasised);

    Path pointer;
    pointer.startNewSubPath (centre.getPointOnCircumference (bodyRadius * 0.45f, angle));
    pointer.lineTo (centre.getPointOnCircumference (bodyRadius * 0.85f, angle));
    g.setColour (enabled ? palette::text : palette::textFaint);
    g.strokePath (pointer, PathStrokeType (2.0f, PathStrokeType::curved, PathStrokeType::rounded));

    g.setColour (emphasised ? palette::text : palette::textDim);
    g.setFont (sansFont (13.0f, Weight::medium));
    g.drawText (slider.getTextFromValue (slider.getValue()), bounds.removeFromBottom (18.0f), Justification::centred);
}

void GillLookAndFeel::drawHeroKnob (juce::Graphics& g, juce::Rectangle<float> bounds, float sliderPos, float startAngle,
                                    float endAngle, juce::Slider& slider)
{
    using namespace juce;

    const bool emphasised = slider.isMouseOverOrDragging();
    const float size = jmin (bounds.getWidth(), bounds.getHeight() - 14.0f);
    const auto area = bounds.withTrimmedBottom (14.0f).withSizeKeepingCentre (size, size).reduced (6.0f);
    const auto centre = area.getCentre();
    const float radius = area.getWidth() * 0.5f;
    const float angle = startAngle + sliderPos * (endAngle - startAngle);

    // Tick ring: a scale to read the value against; the ticks the value has passed light up.
    for (int i = 0; i <= 30; ++i)
    {
        const float t = (float) i / 30.0f;
        const float a = startAngle + (endAngle - startAngle) * t;
        const bool major = i % 5 == 0;
        const bool passed = t <= sliderPos + 1.0e-4f;
        g.setColour (passed ? palette::accent.withAlpha (major ? 0.9f : 0.55f) : (major ? palette::lineBright.brighter (0.3f) : palette::line));
        g.drawLine (Line<float> (centre.getPointOnCircumference (radius - (major ? 5.0f : 3.0f), a), centre.getPointOnCircumference (radius + 1.0f, a)),
                    major ? 1.4f : 1.0f);
    }

    const float arcRadius = radius - 13.0f;
    drawValueArc (g, centre, arcRadius, 3.5f, startAngle, endAngle, angle, startAngle, true, emphasised);

    if (slider.hasKeyboardFocus (false))
        drawFocusRing (g, Rectangle<float> (radius * 2.0f + 10.0f, radius * 2.0f + 10.0f).withCentre (centre), radius + 5.0f);

    const float bodyRadius = radius - 24.0f;
    drawKnobBody (g, centre, bodyRadius, emphasised);

    // Handle riding the end of the value arc.
    const auto handle = centre.getPointOnCircumference (arcRadius, angle);
    g.setColour (palette::accent.withAlpha (0.25f));
    g.fillEllipse (Rectangle<float> (16.0f, 16.0f).withCentre (handle));
    g.setColour (palette::text);
    g.fillEllipse (Rectangle<float> (8.0f, 8.0f).withCentre (handle));

    // The value inside: the number in Plex Sans, its unit in Plex Mono.
    const auto valueText = slider.getTextFromValue (slider.getValue());
    const auto number = valueText.upToFirstOccurrenceOf (" ", false, false);
    const auto unit = valueText.fromFirstOccurrenceOf (" ", false, false);
    const auto valueArea = Rectangle<float> (bodyRadius * 1.9f, 50.0f).withCentre (centre);
    g.setColour (palette::text);
    g.setFont (sansFont (unit.isEmpty() ? 22.0f : 26.0f, Weight::light));
    g.drawText (number, valueArea.withTrimmedBottom (unit.isEmpty() ? 0.0f : 14.0f), Justification::centred);

    if (unit.isNotEmpty())
    {
        g.setColour (palette::textDim);
        g.setFont (captionFont (10.5f));
        g.drawText (unit.toUpperCase(), valueArea.withTrimmedTop (32.0f), Justification::centred);
    }

    const auto startLabel = slider.getProperties()["startLabel"].toString();
    const auto endLabel = slider.getProperties()["endLabel"].toString();
    g.setFont (captionFont (10.5f));
    g.setColour (palette::textDim);
    const auto startPoint = centre.getPointOnCircumference (radius, startAngle);
    const auto endPoint = centre.getPointOnCircumference (radius, endAngle);
    g.drawText (startLabel.toUpperCase(), Rectangle<float> (60.0f, 14.0f).withCentre (startPoint.translated (-2.0f, 14.0f)), Justification::centred);
    g.drawText (endLabel.toUpperCase(), Rectangle<float> (60.0f, 14.0f).withCentre (endPoint.translated (2.0f, 14.0f)), Justification::centred);
}

//==============================================================================
void GillLookAndFeel::drawLinearSlider (juce::Graphics& g, int, int, int, int, float, float, float, juce::Slider::SliderStyle,
                                        juce::Slider& slider)
{
    using namespace juce;

    const auto box = slider.getLocalBounds().toFloat().reduced (0.5f);
    const bool hover = slider.isMouseOverOrDragging();
    g.setColour (hover ? palette::raised : palette::panel);
    g.fillRoundedRectangle (box, 6.0f);
    g.setColour (hover ? palette::lineBright.brighter (0.25f) : palette::lineBright);
    g.drawRoundedRectangle (box, 6.0f, 1.0f);

    if (slider.hasKeyboardFocus (false))
        drawFocusRing (g, box.expanded (0.5f), 6.0f);

    // The track, along the bottom of the box.
    const auto track = Rectangle<float> (box.getX() + 10.0f, box.getBottom() - 8.0f, box.getWidth() - 20.0f, 2.0f);
    const auto& centreProperty = slider.getProperties()["centreValue"];
    const double centreValue = centreProperty.isVoid() ? slider.getMinimum() : (double) centreProperty;
    const float from = track.getX() + track.getWidth() * (float) slider.valueToProportionOfLength (centreValue);
    const float to = track.getX() + track.getWidth() * (float) slider.valueToProportionOfLength (slider.getValue());

    g.setColour (palette::line);
    g.fillRoundedRectangle (track, 1.0f);
    g.setColour (palette::textFaint);
    g.fillRect (Rectangle<float> (from - 0.5f, track.getY() - 3.0f, 1.0f, track.getHeight() + 6.0f));

    if (std::abs (to - from) > 0.5f)
    {
        g.setColour (hover ? palette::accentBright : palette::accent);
        g.fillRect (Rectangle<float>::leftTopRightBottom (jmin (from, to), track.getY(), jmax (from, to), track.getBottom()));
    }

    g.setColour (palette::text);
    g.fillEllipse (Rectangle<float> (7.0f, 7.0f).withCentre ({ to, track.getCentreY() }));

    // The value, and on the right whatever the slider's "detail" property says (e.g. the offset in cents).
    const auto textArea = box.withTrimmedBottom (12.0f).reduced (10.0f, 0.0f).withTrimmedTop (2.0f);
    g.setFont (sansFont (14.0f, Weight::medium));
    g.setColour (palette::text);
    g.drawText (slider.getTextFromValue (slider.getValue()), textArea, Justification::centredLeft);

    const auto detail = slider.getProperties()["detail"].toString();

    if (detail.isNotEmpty())
    {
        g.setFont (captionFont (10.5f));
        g.setColour (palette::textDim);
        g.drawText (detail, textArea, Justification::centredRight);
    }
}

void GillLookAndFeel::drawComboBox (juce::Graphics& g, int width, int height, bool, int, int, int, int, juce::ComboBox& box)
{
    using namespace juce;

    const auto r = Rectangle<float> (0.0f, 0.0f, (float) width, (float) height).reduced (0.5f);
    const bool hover = box.isMouseOver (true);
    g.setColour (hover ? palette::raised : palette::panel);
    g.fillRoundedRectangle (r, 6.0f);
    g.setColour (hover ? palette::lineBright.brighter (0.25f) : palette::lineBright);
    g.drawRoundedRectangle (r, 6.0f, 1.0f);

    if (box.hasKeyboardFocus (true))
        drawFocusRing (g, r.expanded (0.5f), 6.0f);

    const float cx = (float) width - 15.0f, cy = (float) height * 0.5f;
    Path chevron;
    chevron.startNewSubPath (cx - 3.5f, cy - 1.75f);
    chevron.lineTo (cx, cy + 1.75f);
    chevron.lineTo (cx + 3.5f, cy - 1.75f);
    g.setColour (hover ? palette::text : palette::textDim);
    g.strokePath (chevron, PathStrokeType (1.4f, PathStrokeType::curved, PathStrokeType::rounded));
}

juce::Font GillLookAndFeel::getComboBoxFont (juce::ComboBox&)
{
    return sansFont (14.0f, Weight::medium);
}

void GillLookAndFeel::positionComboBoxText (juce::ComboBox& box, juce::Label& label)
{
    label.setBounds (10, 1, box.getWidth() - 30, box.getHeight() - 2);
    label.setFont (getComboBoxFont (box));
}

juce::Font GillLookAndFeel::getPopupMenuFont()
{
    return sansFont (14.0f);
}

void GillLookAndFeel::drawPopupMenuBackground (juce::Graphics& g, int width, int height)
{
    g.fillAll (palette::raised);
    g.setColour (palette::lineBright);
    g.drawRect (0, 0, width, height);
}

void GillLookAndFeel::drawPopupMenuSectionHeader (juce::Graphics& g, const juce::Rectangle<int>& area, const juce::String& sectionName)
{
    g.setFont (captionFont (10.5f));
    g.setColour (palette::textDim);
    g.drawFittedText (sectionName.toUpperCase(), area.withTrimmedLeft (12).withTrimmedTop (4), juce::Justification::centredLeft, 1);
}

void GillLookAndFeel::drawButtonBackground (juce::Graphics& g, juce::Button& button, const juce::Colour&, bool highlighted, bool down)
{
    const auto r = button.getLocalBounds().toFloat().reduced (0.5f);
    const bool on = button.getToggleState();
    g.setColour (down ? palette::accentDeep : (highlighted || on ? palette::raised : palette::panel));
    g.fillRoundedRectangle (r, 6.0f);
    g.setColour (highlighted ? palette::accent.withAlpha (0.7f) : palette::lineBright);
    g.drawRoundedRectangle (r, 6.0f, 1.0f);

    if (button.hasKeyboardFocus (false))
        drawFocusRing (g, r.expanded (0.5f), 6.0f);
}

juce::Font GillLookAndFeel::getTextButtonFont (juce::TextButton&, int)
{
    return sansFont (13.5f, Weight::medium);
}

void GillLookAndFeel::fillTextEditorBackground (juce::Graphics& g, int width, int height, juce::TextEditor&)
{
    g.setColour (palette::raised);
    g.fillRoundedRectangle (juce::Rectangle<float> ((float) width, (float) height), 4.0f);
}

void GillLookAndFeel::drawTextEditorOutline (juce::Graphics& g, int width, int height, juce::TextEditor&)
{
    g.setColour (palette::accent.withAlpha (0.8f));
    g.drawRoundedRectangle (juce::Rectangle<float> ((float) width, (float) height).reduced (0.5f), 4.0f, 1.0f);
}

void GillLookAndFeel::drawCornerResizer (juce::Graphics& g, int w, int h, bool isMouseOver, bool isMouseDragging)
{
    g.setColour ((isMouseOver || isMouseDragging) ? palette::textDim : palette::textFaint.withAlpha (0.6f));

    for (int row = 0; row < 3; ++row)
        for (int col = 2 - row; col < 3; ++col)
            g.fillEllipse ((float) w - 6.0f - (float) (2 - col) * 5.0f, (float) h - 6.0f - (float) (2 - row) * 5.0f, 2.0f, 2.0f);
}

juce::Rectangle<int> GillLookAndFeel::getTooltipBounds (const juce::String& tipText, juce::Point<int> screenPos, juce::Rectangle<int> parentArea)
{
    juce::AttributedString text;
    text.append (tipText, sansFont (13.0f), palette::text);
    juce::TextLayout layout;
    layout.createLayoutWithBalancedLineLengths (text, 260.0f);

    const int w = (int) std::ceil (layout.getWidth()) + 22;
    const int h = (int) std::ceil (layout.getHeight()) + 16;
    return juce::Rectangle<int> (screenPos.x > parentArea.getCentreX() ? screenPos.x - (w + 12) : screenPos.x + 24,
                                 screenPos.y > parentArea.getCentreY() ? screenPos.y - (h + 6) : screenPos.y + 6, w, h)
        .constrainedWithin (parentArea);
}

void GillLookAndFeel::drawTooltip (juce::Graphics& g, const juce::String& tipText, int width, int height)
{
    const auto bounds = juce::Rectangle<int> (width, height).toFloat();
    g.setColour (palette::raised);
    g.fillRoundedRectangle (bounds, 6.0f);
    g.setColour (palette::lineBright);
    g.drawRoundedRectangle (bounds.reduced (0.5f), 6.0f, 1.0f);

    juce::AttributedString text;
    text.append (tipText, sansFont (13.0f), palette::text);
    juce::TextLayout layout;
    layout.createLayoutWithBalancedLineLengths (text, (float) width - 22.0f);
    layout.draw (g, bounds.reduced (11.0f, 8.0f));
}
} // namespace gill
