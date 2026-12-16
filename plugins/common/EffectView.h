#pragma once

#include "GillLookAndFeel.h"
#include "EffectProcessor.h"
#include "PresetBar.h"

#include <juce_gui_basics/juce_gui_basics.h>

namespace gill
{
/** A slider that takes keyboard focus (arrow keys move it) and moves five times slower when a drag
    starts with Shift held. */
struct FocusSlider final : public juce::Slider
{
    void focusGained (FocusChangeType) override { repaint(); }
    void focusLost (FocusChangeType) override { repaint(); }

    void mouseDown (const juce::MouseEvent& e) override
    {
        setMouseDragSensitivity (e.mods.isShiftDown() ? 1200 : 240);
        juce::Slider::mouseDown (e);
    }
};

/** A knob for one parameter: caption above, value under it (drawn by the look and feel). */
class Knob final : public juce::Component
{
public:
    Knob (EffectProcessor&, const juce::String& parameterId, const juce::String& caption, bool hero);

    void paint (juce::Graphics&) override;
    void resized() override;

    FocusSlider slider;
    const int index;

private:
    juce::String caption;
    bool hero;
    std::unique_ptr<juce::AudioProcessorValueTreeState::SliderAttachment> attachment;
};

/** Chips for a choice (one lit) or a single chip for an on/off switch. */
class ChipGroup final : public juce::Component
{
public:
    /** `labels` replace the parameter's own choice names (e.g. shorter ones); empty keeps them. */
    ChipGroup (EffectProcessor&, const juce::String& parameterId, juce::StringArray labels = {});

    void paint (juce::Graphics&) override;
    void resized() override;
    void mouseUp (const juce::MouseEvent&) override;
    void mouseMove (const juce::MouseEvent&) override;
    void mouseExit (const juce::MouseEvent&) override;

    /** Width the chips need at their natural size. */
    int idealWidth() const;

    int selected() const { return value; }
    std::function<void()> onChange;

private:
    int chipAt (juce::Point<int>) const;

    juce::StringArray labels;
    bool toggle;
    int value = 0;
    int hovered = -1;
    std::vector<juce::Rectangle<int>> chips;
    std::unique_ptr<juce::ParameterAttachment> attachment;
};

/** One small text button in the chip style (e.g. "Load…"). */
class ChipButton final : public juce::Button
{
public:
    explicit ChipButton (const juce::String& label) : juce::Button (label) {}
    void paintButton (juce::Graphics&, bool highlighted, bool down) override;
};

/** The base of every effect's window, laid out at a fixed size; the editor scales it.
    Draws the header (wordmark, version, preset bar and a hairline) and keeps a silent "shadow"
    copy of the effect, set like the real one, for the displays to ask (the EQ's curve...). */
class EffectView : public juce::Component, private juce::Timer
{
public:
    static constexpr int margin = 32;
    static constexpr int contentTop = 104;

    EffectView (EffectProcessor&, int width, int height);
    ~EffectView() override;

    void paint (juce::Graphics&) override;
    void resized() override;

    /** Brings the displays up to date: the shadow's settings, meters. Called 30 times a second,
        and directly by the snapshot tool. */
    void refresh();

    /** Opens the preset name for typing (the snapshot tool shows it). */
    void startRenamingPreset() { presetBar.startRenaming(); }

protected:
    Knob& addKnob (const juce::String& parameterId, const juce::String& caption = {}, bool hero = false);
    ChipGroup& addChips (const juce::String& parameterId, juce::StringArray labels = {});

    /** Lays knobs out in a centred row: `cell` wide each, top at `y`. */
    static void layoutRow (const std::vector<Knob*>& knobs, int y, int cell, int width, int height = 104);

    /** Called by `refresh` after the shadow is updated. */
    virtual void update() {}

    /** The current value of a parameter, in its units. */
    float value (const juce::String& parameterId) const;

    /** A caption in the house style (mono capitals). */
    static void drawCaption (juce::Graphics&, const juce::String& text, juce::Rectangle<int> area,
                             juce::Justification = juce::Justification::centredLeft);

    EffectProcessor& processor;
    Fx shadow;
    std::vector<std::unique_ptr<Knob>> knobs;
    std::vector<std::unique_ptr<ChipGroup>> chipGroups;

private:
    void timerCallback() override { refresh(); }

    PresetBar presetBar;
    int presetCountdown = 0;
};

/** Makes the view for the processor's effect (Views.cpp). */
std::unique_ptr<EffectView> createView (EffectProcessor&);

/** The plugin window: holds the view and scales it, keeping its proportions. */
class EffectEditor final : public juce::AudioProcessorEditor
{
public:
    explicit EffectEditor (EffectProcessor&);
    ~EffectEditor() override;

    void paint (juce::Graphics&) override;
    void resized() override;

    EffectView& getView() { return *view; }

private:
    EffectProcessor& effect;
    GillLookAndFeel lookAndFeel;
    std::unique_ptr<EffectView> view;
    juce::TooltipWindow tooltips { this, 700 };
    int baseWidth, baseHeight;
    bool rememberSize = false;
};
} // namespace gill
