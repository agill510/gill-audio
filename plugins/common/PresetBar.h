#pragma once

#include "PresetManager.h"

#include <juce_gui_basics/juce_gui_basics.h>

namespace gill
{
/** The header's preset control: the loaded preset's name (click it to rename; the new name is
    saved straight away), a dot when the settings have moved off it, a chevron that lists the
    presets, and Save. */
class PresetBar final : public juce::Component, private juce::Timer
{
public:
    explicit PresetBar (PresetManager&);

    /** Picks up changes made elsewhere (a preset loaded with the session, knobs moved). */
    void refresh();

    /** Opens the name for typing, all of it selected. */
    void startRenaming();

    void paint (juce::Graphics&) override;
    void resized() override;

private:
    /** The name: on hover it shows that it can be edited (a lighter field and a pencil). */
    struct NameLabel final : public juce::Label
    {
        void paint (juce::Graphics&) override;
        void mouseEnter (const juce::MouseEvent&) override { repaint(); }
        void mouseExit (const juce::MouseEvent&) override { repaint(); }
        juce::TextEditor* createEditorComponent() override;

        bool modified = false;
    };

    struct ChevronButton final : public juce::Button
    {
        ChevronButton() : juce::Button ("Presets") {}
        void paintButton (juce::Graphics&, bool highlighted, bool down) override;
    };

    void timerCallback() override;
    void showMenu();
    void nameEdited();
    void save();
    void flashSaved();

    PresetManager& presets;
    NameLabel name;
    ChevronButton menuButton;
    juce::TextButton saveButton { "Save" };
    juce::Rectangle<int> field;
};
} // namespace gill
