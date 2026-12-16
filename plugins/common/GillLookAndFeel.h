#pragma once

#include <juce_gui_basics/juce_gui_basics.h>

namespace gill
{
/** Gill-Tune's colours: black and blue. The ground is near black, controls sit one step lighter,
    text is a cool white in two strengths, and blue goes on the things that matter: the corrected
    pitch, Retune Speed and each knob's value. */
namespace palette
{
    inline const juce::Colour background { 0xff07090c }; // the window's ground
    inline const juce::Colour panel { 0xff0c1016 };      // control faces, knob bodies
    inline const juce::Colour raised { 0xff111720 };     // hovered controls, menus
    inline const juce::Colour line { 0xff19212c };       // hairlines and inactive tracks
    inline const juce::Colour lineBright { 0xff263243 }; // control edges
    inline const juce::Colour text { 0xffe6edf6 };       // cool white
    inline const juce::Colour textDim { 0xff8593a7 };    // labels; 6:1 on the ground
    inline const juce::Colour textFaint { 0xff4a5668 };  // placeholders and idle readouts only
    inline const juce::Colour accent { 0xff4c8dff };     // blue: corrected pitch, values
    inline const juce::Colour accentBright { 0xff8cb8ff }; // highlights on the accent
    inline const juce::Colour accentDeep { 0xff17305c };   // the in-tune window, selection fills
    inline const juce::Colour input { 0xff9fb0c8 };      // steel: detected pitch
} // namespace palette

enum class Weight
{
    light,
    regular,
    medium,
    semibold
};

/** IBM Plex Sans: everything people read first (values, menus, the note name, the wordmark). */
juce::Font sansFont (float height, Weight weight = Weight::regular);

/** IBM Plex Mono: subtext (captions, units, status, the version). */
juce::Font monoFont (float height, bool medium = false);

/** Captions above and under controls: small Plex Mono capitals, slightly spaced. Callers upper-case
    the text. 11 stays above the 10 pt macOS minimum down to the smallest window size (0.9x). */
juce::Font captionFont (float height = 11.0f);

/** Shorthands kept for the components that predate the redesign. */
inline juce::Font uiFont (float height, bool bold = false) { return sansFont (height, bold ? Weight::medium : Weight::regular); }
inline juce::Font labelFont (float height = 11.0f) { return captionFont (height); }

/** Keyboard focus ring drawn around a control's bounds. */
void drawFocusRing (juce::Graphics&, juce::Rectangle<float> bounds, float radius);

/** Knobs read these component properties:
      "hero"       large style with the value inside and end labels
      "bipolar"    value arc grows from the centre
      "startLabel" / "endLabel"   text under the two ends of the arc (hero only) */
class GillLookAndFeel final : public juce::LookAndFeel_V4
{
public:
    GillLookAndFeel();

    void drawRotarySlider (juce::Graphics&, int x, int y, int width, int height, float sliderPos,
                           float rotaryStartAngle, float rotaryEndAngle, juce::Slider&) override;

    /** Horizontal sliders are drawn as a bar in a box like the combo boxes: the value inside, a thin
        track along the bottom lit from the slider's "centreValue" property (or its start) to the value. */
    void drawLinearSlider (juce::Graphics&, int x, int y, int width, int height, float sliderPos, float minSliderPos,
                           float maxSliderPos, juce::Slider::SliderStyle, juce::Slider&) override;

    void drawComboBox (juce::Graphics&, int width, int height, bool isButtonDown, int buttonX, int buttonY,
                       int buttonW, int buttonH, juce::ComboBox&) override;
    juce::Font getComboBoxFont (juce::ComboBox&) override;
    void positionComboBoxText (juce::ComboBox&, juce::Label&) override;

    juce::Font getPopupMenuFont() override;
    void drawPopupMenuBackground (juce::Graphics&, int width, int height) override;
    void drawPopupMenuSectionHeader (juce::Graphics&, const juce::Rectangle<int>& area, const juce::String& sectionName) override;

    void drawButtonBackground (juce::Graphics&, juce::Button&, const juce::Colour& backgroundColour,
                               bool shouldDrawButtonAsHighlighted, bool shouldDrawButtonAsDown) override;
    juce::Font getTextButtonFont (juce::TextButton&, int buttonHeight) override;

    void fillTextEditorBackground (juce::Graphics&, int width, int height, juce::TextEditor&) override;
    void drawTextEditorOutline (juce::Graphics&, int width, int height, juce::TextEditor&) override;

    void drawTooltip (juce::Graphics&, const juce::String& text, int width, int height) override;
    void drawCornerResizer (juce::Graphics&, int w, int h, bool isMouseOver, bool isMouseDragging) override;
    juce::Rectangle<int> getTooltipBounds (const juce::String& tipText, juce::Point<int> screenPos, juce::Rectangle<int> parentArea) override;

private:
    void drawSmallKnob (juce::Graphics&, juce::Rectangle<float>, float sliderPos, float startAngle, float endAngle, juce::Slider&);
    void drawHeroKnob (juce::Graphics&, juce::Rectangle<float>, float sliderPos, float startAngle, float endAngle, juce::Slider&);
};
} // namespace gill
