//! "Add to playlist": which of the user's playlists, with the ones that have the tracks
//! already marked, and a button to take them out of such a playlist without leaving.

use std::cell::RefCell;
use std::rc::Rc;

use live_region::Priority;
use tidality_core::{PlaylistChoice, TrackItem};
use wxdragon::prelude::*;

use crate::strings as s;

const PAD: i32 = 6;
const ID_REMOVE: i32 = ID_HIGHEST + 300;

pub(super) enum Chosen {
    New,
    /// An index into the choices.
    Playlist(usize),
}

/// Shows the choices, `tracks` being what's to be added and `what` the list's label naming
/// it. `start_on_new` starts on "New playlist…" rather than the first playlist. `remove`
/// takes the tracks out of a playlist, which the dialog then shows without them. Returns
/// the choice, and the choices as they are once the dialog closes.
pub(super) fn show(
    parent: &Frame,
    choices: Vec<PlaylistChoice>,
    tracks: &[TrackItem],
    what: &str,
    start_on_new: bool,
    remove: impl Fn(&PlaylistChoice) + 'static,
) -> (Option<Chosen>, Vec<PlaylistChoice>) {
    let tracks_count = tracks.len();
    let one = tracks.first().filter(|_| tracks_count == 1).map(|t| t.title.clone());
    let choices = Rc::new(RefCell::new(choices));
    let remove = Rc::new(remove);

    let dialog = Dialog::builder(parent, s::PLAYLIST_TITLE).build();
    let panel = Panel::builder(&dialog).with_style(PanelStyle::TabTraversal).build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    // A lone & would be a mnemonic and vanish ("Weihnachtsmann & Co. KG").
    let label = StaticText::builder(&panel).with_label(&what.replace('&', "&&")).build();
    sizer.add(&label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, PAD);
    let rows: Vec<String> = std::iter::once(s::PLAYLIST_NEW.to_owned())
        .chain(choices.borrow().iter().map(|c| s::playlist_choice(c, tracks_count)))
        .collect();
    let list = ListBox::builder(&panel).with_choices(rows).with_size(Size::new(420, 260)).build();
    sizer.add(&list, 1, SizerFlag::All | SizerFlag::Expand, PAD);

    let buttons = BoxSizer::builder(Orientation::Horizontal).build();
    buttons.add_stretch_spacer(1);
    let add = Button::builder(&panel).with_id(ID_OK).with_label(s::PLAYLIST_ADD).build();
    let remove_button = Button::builder(&panel)
        .with_id(ID_REMOVE)
        .with_label(if one.is_some() { s::PLAYLIST_REMOVE_TRACK } else { s::PLAYLIST_REMOVE_TRACKS })
        .build();
    let cancel = Button::builder(&panel).with_id(ID_CANCEL).with_label(s::CANCEL).build();
    for b in [&add, &remove_button, &cancel] {
        buttons.add(b, 0, SizerFlag::All, PAD);
    }
    sizer.add_sizer(&buttons, 0, SizerFlag::Expand, 0);
    panel.set_sizer(sizer, true);
    let outer = BoxSizer::builder(Orientation::Vertical).build();
    outer.add(&panel, 1, SizerFlag::Expand, 0);
    dialog.set_sizer_and_fit(outer, true);
    add.set_default();
    dialog.set_affirmative_id(ID_OK);
    dialog.set_escape_id(ID_CANCEL);

    // Row 0 is "New playlist…"; the rest are the choices.
    let found_at = {
        let choices = choices.clone();
        move |row: Option<u32>| -> Option<usize> {
            let i = (row? as usize).checked_sub(1)?;
            (!choices.borrow().get(i)?.found.is_empty()).then_some(i)
        }
    };
    let update_button = {
        let found_at = found_at.clone();
        move || remove_button.enable(found_at(list.get_selection()).is_some())
    };
    // One track starts on the first playlist, the one changed last, rather than "New
    // playlist…"; many tracks start on "New playlist…", so Enter can't drop them into it.
    list.set_selection(u32::from(!start_on_new && !choices.borrow().is_empty()), true);
    update_button();
    {
        let update_button = update_button.clone();
        list.on_selection_changed(move |_| update_button());
    }

    let take_out = {
        let choices = choices.clone();
        move || {
            let Some(i) = found_at(list.get_selection()) else { return };
            let mut all = choices.borrow_mut();
            remove(&all[i]);
            let gone = all[i].found.len() as u32;
            if let Some(n) = all[i].playlist.track_count.as_mut() {
                *n = n.saturating_sub(gone);
            }
            all[i].found.clear();
            list.set_string(i as u32 + 1, &s::playlist_choice(&all[i], tracks_count));
            let said = s::removed_from_playlist(&all[i].playlist);
            drop(all);
            // The button goes grey: the focus mustn't stay on it.
            update_button();
            list.set_focus();
            super::announce(label, &said, Priority::Medium);
        }
    };
    {
        let take_out = take_out.clone();
        remove_button.on_click(move |_| take_out());
    }
    list.on_key_down(move |event| {
        if let WindowEventData::Keyboard(key) = &event
            && key.get_key_code() == Some(WXK_DELETE)
        {
            key.event.skip(false);
            take_out();
            return;
        }
        event.skip(true);
    });

    dialog.centre();
    list.set_focus();
    let answer = dialog.show_modal();
    let chosen = (answer == ID_OK)
        .then(|| list.get_selection())
        .flatten()
        .map(|row| if row == 0 { Chosen::New } else { Chosen::Playlist(row as usize - 1) });
    dialog.destroy();
    let choices = Rc::try_unwrap(choices).map(RefCell::into_inner).unwrap_or_else(|rc| rc.borrow().clone());
    (chosen, choices)
}

/// A question with two buttons named for what they do, and Cancel: `wx_utils::ask`, but
/// destroying the dialog once it's answered.
pub(super) fn ask(parent: &Frame, message: &str, title: &str, yes: &str, no: &str) -> wx_utils::Answer {
    let dialog = Dialog::builder(parent, title).build();
    let label = StaticText::builder(&dialog).with_label(message).build();
    let yes_button = Button::builder(&dialog).with_id(ID_YES).with_label(yes).build();
    let no_button = Button::builder(&dialog).with_id(ID_NO).with_label(no).build();
    let cancel_button = Button::builder(&dialog).with_id(ID_CANCEL).with_label(s::CANCEL).build();
    dialog.set_escape_id(ID_CANCEL);
    dialog.set_affirmative_id(ID_YES);
    yes_button.set_default();
    // wx ends the dialog by itself only for the affirmative and escape buttons.
    no_button.on_click(move |_| dialog.end_modal(ID_NO));
    let content = BoxSizer::builder(Orientation::Vertical).build();
    content.add(&label, 0, SizerFlag::All, PAD);
    let buttons = BoxSizer::builder(Orientation::Horizontal).build();
    buttons.add_stretch_spacer(1);
    for b in [&yes_button, &no_button, &cancel_button] {
        buttons.add(b, 0, SizerFlag::All, PAD);
    }
    content.add_sizer(&buttons, 0, SizerFlag::Expand, 0);
    dialog.set_sizer_and_fit(content, true);
    dialog.centre();
    let answer = match dialog.show_modal() {
        ID_YES => wx_utils::Answer::Yes,
        ID_NO => wx_utils::Answer::No,
        _ => wx_utils::Answer::Cancel,
    };
    dialog.destroy();
    answer
}
