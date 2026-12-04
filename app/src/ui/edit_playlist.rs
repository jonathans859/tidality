//! The Edit playlist dialog: name, description, and whether it's public.
//!
//! Standard controls, each label created right before its control so screen readers name
//! the control after it. The name is focused and selected, so typing replaces it and
//! Enter saves; Enter in the description starts a new line. Escape cancels.

use tidality_core::PlaylistDetails;
use wxdragon::prelude::*;

use crate::strings as s;

const PAD: i32 = 6;

/// Shows the dialog over `parent`, filled in from `current`. `None` when cancelled, or
/// when nothing was changed.
pub(super) fn show(parent: &Frame, current: &PlaylistDetails) -> Option<PlaylistDetails> {
    let dialog = Dialog::builder(parent, s::EDIT_PLAYLIST_TITLE).build();
    let panel = Panel::builder(&dialog).with_style(PanelStyle::TabTraversal).build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();

    let name_label = StaticText::builder(&panel).with_label(s::EDIT_PLAYLIST_NAME).build();
    sizer.add(&name_label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, PAD);
    let name = TextCtrl::builder(&panel).build();
    name.set_value(&current.title);
    name.set_name(&s::EDIT_PLAYLIST_NAME.replace('&', ""));
    sizer.add(&name, 0, SizerFlag::All | SizerFlag::Expand, PAD);

    let description_label = StaticText::builder(&panel).with_label(s::EDIT_PLAYLIST_DESCRIPTION).build();
    sizer.add(&description_label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, PAD);
    let description = TextCtrl::builder(&panel).with_style(TextCtrlStyle::MultiLine).build();
    description.set_value(&current.description);
    description.set_name(&s::EDIT_PLAYLIST_DESCRIPTION.replace('&', ""));
    description.set_min_size(Size::new(360, 90));
    sizer.add(&description, 1, SizerFlag::All | SizerFlag::Expand, PAD);

    let public = CheckBox::builder(&panel).with_label(s::EDIT_PLAYLIST_PUBLIC).build();
    public.set_value(current.public);
    sizer.add(&public, 0, SizerFlag::All | SizerFlag::Expand, PAD);

    let buttons = BoxSizer::builder(Orientation::Horizontal).build();
    buttons.add_stretch_spacer(1);
    let ok = Button::builder(&panel).with_id(ID_OK).with_label(s::OK).build();
    let cancel = Button::builder(&panel).with_id(ID_CANCEL).with_label(s::CANCEL).build();
    buttons.add(&ok, 0, SizerFlag::All, PAD);
    buttons.add(&cancel, 0, SizerFlag::All, PAD);
    sizer.add_sizer(&buttons, 0, SizerFlag::Expand, 0);
    panel.set_sizer(sizer, true);
    let outer = BoxSizer::builder(Orientation::Vertical).build();
    outer.add(&panel, 1, SizerFlag::Expand, 0);
    dialog.set_sizer_and_fit(outer, true);
    ok.set_default();
    dialog.set_affirmative_id(ID_OK);
    dialog.set_escape_id(ID_CANCEL);
    dialog.centre();
    name.set_focus();
    name.select_all();

    let answer = dialog.show_modal();
    let edited = PlaylistDetails {
        title: name.get_value().trim().to_owned(),
        // Windows' multi-line field gives line breaks as \r\n; TIDAL keeps \n.
        description: description.get_value().replace("\r\n", "\n").trim().to_owned(),
        public: public.get_value(),
    };
    dialog.destroy();
    // A playlist needs a name: an empty one keeps the old.
    let edited = PlaylistDetails { title: if edited.title.is_empty() { current.title.clone() } else { edited.title }, ..edited };
    let unchanged = edited.title == current.title
        && edited.description == current.description.replace("\r\n", "\n").trim()
        && edited.public == current.public;
    (answer == ID_OK && !unchanged).then_some(edited)
}
