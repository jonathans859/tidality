//! The Settings dialog: where the sound goes, where the queue shows, lyrics search, and
//! updates.
//!
//! Standard controls only, each label created right before its control so screen readers
//! name the control after it. OK is the default button and Escape cancels.

use tidality_core::{Layout, OutputPrefs, Settings, UpdateChannel};
use wxdragon::prelude::*;

use crate::strings as s;

const PAD: i32 = 6;

/// What the dialog was closed with.
pub(super) struct Chosen {
    pub output: OutputPrefs,
    pub layout: Layout,
    pub check_for_updates: bool,
    pub update_channel: UpdateChannel,
    pub lyrics_search: bool,
    pub lyrics_online: bool,
}

/// Shows the dialog over `parent`, filled in from `current`. `None` when cancelled.
pub(super) fn show(parent: &Frame, current: &Settings) -> Option<Chosen> {
    // The default device first, then what's there, then a saved device that isn't.
    let mut devices: Vec<Option<String>> = vec![None];
    devices.extend(tidality_core::output_devices().into_iter().map(Some));
    let missing = current.output_device.as_ref().filter(|d| !devices.contains(&Some((*d).clone()))).cloned();
    let mut names: Vec<String> = devices.iter().map(|d| d.clone().unwrap_or_else(|| s::DEFAULT_DEVICE.to_owned())).collect();
    if let Some(d) = missing {
        names.push(s::device_not_connected(&d));
        devices.push(Some(d));
    }
    let selected = devices.iter().position(|d| *d == current.output_device).unwrap_or(0);

    let dialog = Dialog::builder(parent, s::SETTINGS_TITLE).build();
    let panel = Panel::builder(&dialog).with_style(PanelStyle::TabTraversal).build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();

    let device_label = StaticText::builder(&panel).with_label(s::SETTINGS_DEVICE).build();
    sizer.add(&device_label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, PAD);
    let device = Choice::builder(&panel).with_choices(names).build();
    device.set_selection(selected as u32);
    sizer.add(&device, 0, SizerFlag::All | SizerFlag::Expand, PAD);

    // Windows only: elsewhere there's no such mode to offer.
    let exclusive = cfg!(target_os = "windows").then(|| {
        let c = CheckBox::builder(&panel).with_label(s::SETTINGS_EXCLUSIVE).build();
        c.set_value(current.exclusive);
        sizer.add(&c, 0, SizerFlag::All | SizerFlag::Expand, PAD);
        c
    });
    let applies = StaticText::builder(&panel).with_label(s::SETTINGS_OUTPUT_APPLIES).build();
    sizer.add(&applies, 0, SizerFlag::All, PAD);

    let check_box = |label: &str, value: bool| {
        let c = CheckBox::builder(&panel).with_label(label).build();
        c.set_value(value);
        sizer.add(&c, 0, SizerFlag::All | SizerFlag::Expand, PAD);
        c
    };
    let queue_in_main = check_box(s::SETTINGS_QUEUE_IN_MAIN, current.layout.queue_in_main);
    let queue_in_player = check_box(s::SETTINGS_QUEUE_IN_PLAYER, current.layout.queue_in_player);
    let lyrics = check_box(s::SETTINGS_LYRICS, current.lyrics_search);
    let lyrics_online = check_box(s::SETTINGS_LYRICS_ONLINE, current.lyrics_online);
    // The online lookup only means something while lyrics search is on.
    lyrics_online.enable(current.lyrics_search);
    lyrics.on_toggled(move |event| lyrics_online.enable(event.is_checked()));

    let check = CheckBox::builder(&panel).with_label(s::SETTINGS_CHECK_UPDATES).build();
    check.set_value(current.check_for_updates);
    sizer.add(&check, 0, SizerFlag::All | SizerFlag::Expand, PAD);
    let channel_label = StaticText::builder(&panel).with_label(s::SETTINGS_CHANNEL).build();
    sizer.add(&channel_label, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, PAD);
    let channels = [UpdateChannel::Stable, UpdateChannel::Development];
    let channel = Choice::builder(&panel).with_choices(channels.iter().map(|c| s::channel_name(*c).to_owned()).collect()).build();
    channel.set_selection(channels.iter().position(|c| *c == current.update_channel).unwrap_or(0) as u32);
    sizer.add(&channel, 0, SizerFlag::All | SizerFlag::Expand, PAD);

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
    device.set_focus();

    let answer = dialog.show_modal();
    let chosen = (answer == ID_OK).then(|| Chosen {
        output: OutputPrefs {
            device: device.get_selection().and_then(|i| devices.get(i as usize).cloned()).flatten(),
            exclusive: exclusive.as_ref().is_some_and(CheckBox::get_value),
        },
        layout: Layout {
            queue_in_main: queue_in_main.get_value(),
            queue_in_player: queue_in_player.get_value(),
        },
        check_for_updates: check.get_value(),
        update_channel: channel.get_selection().and_then(|i| channels.get(i as usize).copied()).unwrap_or_default(),
        lyrics_search: lyrics.get_value(),
        lyrics_online: lyrics_online.get_value(),
    });
    dialog.destroy();
    chosen
}
