#include "PresetBar.h"
#include "GillLookAndFeel.h"

namespace gill
{
namespace
{
    const juce::String untitled ("Untitled");

    enum MenuIds
    {
        factoryBase = 1,
        userBase = 1000,
        saveAsNew = 900,
        renameItem,
        deleteItem,
        showFolder
    };
} // namespace

PresetBar::PresetBar (PresetManager& manager) : presets (manager)
{
    name.setEditable (true, false, false);
    name.setMouseCursor (juce::MouseCursor::IBeamCursor);
    name.setFont (sansFont (14.0f, Weight::medium));
    name.setJustificationType (juce::Justification::centredLeft);
    name.setColour (juce::Label::backgroundWhenEditingColourId, palette::raised);
    name.setColour (juce::Label::outlineWhenEditingColourId, palette::accent.withAlpha (0.8f));
    name.setColour (juce::Label::textWhenEditingColourId, palette::text);
    name.setTitle ("Preset name");
    name.setTooltip ("Click to rename. The new name is saved right away.");
    name.onTextChange = [this] { nameEdited(); };
    addAndMakeVisible (name);

    menuButton.setTitle ("Presets");
    menuButton.setTooltip ("Choose a preset");
    menuButton.onClick = [this] { showMenu(); };
    addAndMakeVisible (menuButton);

    saveButton.setTitle ("Save preset");
    saveButton.setTooltip ("Save the current settings into this preset. On a factory preset, saves them as a new one of your own.");
    saveButton.onClick = [this] { save(); };
    addAndMakeVisible (saveButton);

    refresh();
}

void PresetBar::refresh()
{
    if (name.isBeingEdited())
        return;

    const auto entry = presets.current();
    const auto text = entry.name.isNotEmpty() ? entry.name : untitled;
    const bool modified = presets.isModified();

    if (name.getText() != text)
        name.setText (text, juce::dontSendNotification);

    if (name.modified != modified)
    {
        name.modified = modified;
        name.repaint();
    }
}

void PresetBar::startRenaming()
{
    name.showEditor();
}

void PresetBar::nameEdited()
{
    const auto typed = name.getText().trim();

    // Typing the placeholder, or nothing, changes nothing.
    if (typed.isNotEmpty() && ! (presets.current().name.isEmpty() && typed == untitled))
        presets.rename (typed);

    refresh();
}

void PresetBar::save()
{
    const bool wasOwn = ! presets.current().isFactory() && presets.current().name.isNotEmpty();
    const auto saved = presets.save();

    if (saved.name.isEmpty())
        return;

    refresh();

    // A new preset was made from a factory one (or from none): let them name it right away.
    if (wasOwn)
        flashSaved();
    else
        startRenaming();
}

void PresetBar::flashSaved()
{
    saveButton.setButtonText ("Saved");
    startTimer (1200);
}

void PresetBar::timerCallback()
{
    stopTimer();
    saveButton.setButtonText ("Save");
}

void PresetBar::showMenu()
{
    const auto loaded = presets.current();
    const auto factory = presets.factoryPresets();
    const auto user = presets.userPresets();

    juce::PopupMenu menu;
    menu.addSectionHeader ("Factory");

    for (const auto& entry : factory)
        menu.addItem (factoryBase + entry.factoryIndex, entry.name, true, loaded.isFactory() && loaded.factoryIndex == entry.factoryIndex);

    menu.addSectionHeader ("My presets");

    if (user.empty())
        menu.addItem (-1, "None yet: press Save", false);

    for (size_t i = 0; i < user.size(); ++i)
        menu.addItem (userBase + (int) i, user[i].name, true, ! loaded.isFactory() && loaded.file == user[i].file);

    menu.addSeparator();
    menu.addItem (saveAsNew, "Save as new preset");
    menu.addItem (renameItem, "Rename");

    if (! loaded.isFactory() && loaded.name.isNotEmpty())
        menu.addItem (deleteItem, "Delete \"" + loaded.name + "\"");

    menu.addItem (showFolder, "Show presets folder");

    juce::Component::SafePointer<PresetBar> safe (this);
    menu.showMenuAsync (juce::PopupMenu::Options().withTargetComponent (this).withMinimumWidth (field.getWidth()),
                        [safe, factory, user] (int result)
                        {
                            if (safe == nullptr || result == 0)
                                return;

                            auto& self = *safe;

                            if (result >= userBase && result - userBase < (int) user.size())
                                self.presets.load (user[(size_t) (result - userBase)]);
                            else if (result >= factoryBase && result - factoryBase < (int) factory.size())
                                self.presets.load (factory[(size_t) (result - factoryBase)]);
                            else if (result == saveAsNew)
                            {
                                if (self.presets.saveAsNew (self.presets.current().name).name.isNotEmpty())
                                {
                                    self.refresh();
                                    self.startRenaming();
                                }
                            }
                            else if (result == renameItem)
                                self.startRenaming();
                            else if (result == deleteItem)
                                self.presets.deleteCurrent();
                            else if (result == showFolder)
                            {
                                self.presets.getDirectory().createDirectory();
                                self.presets.getDirectory().revealToUser();
                            }

                            self.refresh();
                        });
}

void PresetBar::resized()
{
    auto r = getLocalBounds();
    saveButton.setBounds (r.removeFromRight (68));
    r.removeFromRight (8);
    field = r;
    menuButton.setBounds (r.removeFromRight (34).reduced (1));
    name.setBounds (r.reduced (3));
}

void PresetBar::paint (juce::Graphics& g)
{
    const auto box = field.toFloat().reduced (0.5f);
    g.setColour (palette::panel);
    g.fillRoundedRectangle (box, 6.0f);
    g.setColour (palette::lineBright);
    g.drawRoundedRectangle (box, 6.0f, 1.0f);

    // Divider between the name and the list.
    g.setColour (palette::line);
    g.fillRect (juce::Rectangle<float> ((float) menuButton.getX() - 1.0f, box.getY() + 7.0f, 1.0f, box.getHeight() - 14.0f));
}

//==============================================================================
void PresetBar::NameLabel::paint (juce::Graphics& g)
{
    using namespace juce;

    if (isBeingEdited())
        return;

    const auto r = getLocalBounds().toFloat();
    const bool hover = isMouseOver();

    if (hover)
    {
        g.setColour (palette::raised);
        g.fillRoundedRectangle (r, 4.0f);
    }

    const auto nameFont = sansFont (14.0f, Weight::medium);
    const auto textArea = r.withTrimmedLeft (8.0f).withTrimmedRight (26.0f);
    const float textWidth = jmin (textArea.getWidth() - 12.0f, GlyphArrangement::getStringWidth (nameFont, getText()));
    g.setFont (nameFont);
    g.setColour (palette::text);
    g.drawFittedText (getText(), textArea.withWidth (textWidth + 2.0f).toNearestInt(), Justification::centredLeft, 1, 1.0f);

    // Settings moved off the preset: a blue dot after the name, until it's saved.
    if (modified)
    {
        g.setColour (palette::accent);
        g.fillEllipse (Rectangle<float> (6.0f, 6.0f).withCentre ({ textArea.getX() + textWidth + 9.0f, r.getCentreY() }));
    }

    // A pencil, on hover: click to rename.
    if (hover)
    {
        const auto c = Point<float> (r.getRight() - 14.0f, r.getCentreY());
        Path pencil;
        pencil.startNewSubPath (c.translated (-4.5f, 4.5f));
        pencil.lineTo (c.translated (3.0f, -3.0f));
        pencil.startNewSubPath (c.translated (1.5f, -4.5f));
        pencil.lineTo (c.translated (4.5f, -1.5f));
        g.setColour (palette::textDim);
        g.strokePath (pencil, PathStrokeType (1.4f, PathStrokeType::curved, PathStrokeType::rounded));
    }
}

juce::TextEditor* PresetBar::NameLabel::createEditorComponent()
{
    auto* textEditor = juce::Label::createEditorComponent();
    textEditor->setFont (sansFont (14.0f, Weight::medium));
    textEditor->setIndents (8, 0);
    textEditor->setJustification (juce::Justification::centredLeft);
    textEditor->setInputRestrictions (64);
    return textEditor;
}

void PresetBar::ChevronButton::paintButton (juce::Graphics& g, bool highlighted, bool down)
{
    using namespace juce;

    const auto r = getLocalBounds().toFloat();

    if (highlighted || down)
    {
        g.setColour (down ? palette::accentDeep : palette::raised);
        g.fillRoundedRectangle (r.reduced (2.0f), 4.0f);
    }

    const auto c = r.getCentre();
    Path chevron;
    chevron.startNewSubPath (c.x - 3.5f, c.y - 1.75f);
    chevron.lineTo (c.x, c.y + 1.75f);
    chevron.lineTo (c.x + 3.5f, c.y - 1.75f);
    g.setColour (highlighted ? palette::text : palette::textDim);
    g.strokePath (chevron, PathStrokeType (1.4f, PathStrokeType::curved, PathStrokeType::rounded));

    if (hasKeyboardFocus (false))
        drawFocusRing (g, r, 4.0f);
}
} // namespace gill
