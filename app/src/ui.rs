//! The main window.
//!
//! One frame whose panel shows one view at a time: the login, or search and playback.
//! Views are swapped by showing and hiding their controls, so hidden ones drop out of the
//! tab order and the accessibility tree. Everything here runs on the GUI thread; the engine
//! answers through a channel that a timer drains.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver};

use live_region::Priority;
use tidality_core::{
    Command, Container, Engine, Event as CoreEvent, Failure, NowPlaying, Quality, SearchResults, TrackItem,
};
use wxdragon::prelude::*;

use crate::strings as s;

const ID_LOG_OUT: i32 = ID_HIGHEST + 1;
const ID_EXIT: i32 = ID_HIGHEST + 2;
const ID_PAUSE: i32 = ID_HIGHEST + 3;
const ID_STOP: i32 = ID_HIGHEST + 4;
const ID_VOLUME_UP: i32 = ID_HIGHEST + 5;
const ID_VOLUME_DOWN: i32 = ID_HIGHEST + 6;
const ID_POSITION: i32 = ID_HIGHEST + 7;
const ID_BACK: i32 = ID_HIGHEST + 8;
const ID_SEARCH: i32 = ID_HIGHEST + 9;
/// Four ids from here: Tracks, Albums, Artists, Playlists.
const ID_KIND: i32 = ID_HIGHEST + 20;
/// Four ids from here, in `Quality::ALL_BEST_FIRST` order.
const ID_QUALITY: i32 = ID_HIGHEST + 30;

const VOLUME_STEP: f32 = 0.05;
const PAD: i32 = 6;
/// How often the engine's events are picked up.
const POLL_MS: i32 = 50;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Tracks,
    Albums,
    Artists,
    Playlists,
}

impl Kind {
    const ALL: [Kind; 4] = [Kind::Tracks, Kind::Albums, Kind::Artists, Kind::Playlists];

    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    /// Waiting for the engine to say whether anyone is logged in.
    Starting,
    Login,
    Main,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Login {
    /// The two login buttons.
    Idle,
    /// A login is being prepared.
    Waiting,
    /// The browser login's address is showing, waiting for the pasted redirect.
    Browser,
    /// The redirect went to TIDAL.
    Finishing,
    /// A device code is showing; TIDAL is polled until it's approved.
    Device,
}

/// What the results list shows.
enum Screen {
    Search,
    Container { container: Container, tracks: Vec<TrackItem> },
}

struct Place {
    screen: Screen,
    /// Row to select when coming back here.
    selection: u32,
}

/// Every widget. All are `Copy`, so this is too.
#[derive(Clone, Copy)]
struct Ui {
    frame: Frame,
    panel: Panel,
    status: StaticText,

    intro: StaticText,
    login_browser: Button,
    login_device: Button,
    steps: StaticText,
    link_label: StaticText,
    link: TextCtrl,
    copy: Button,
    open: Button,
    redirect_label: StaticText,
    redirect: TextCtrl,
    finish: Button,
    cancel: Button,

    search_label: StaticText,
    search: TextCtrl,
    kind_label: StaticText,
    kind: Choice,
    results_label: StaticText,
    results: ListBox,
    now_label: StaticText,
    now: TextCtrl,
}

struct State {
    engine: Option<Engine>,
    view: View,
    login: Login,
    results: Option<SearchResults>,
    kind: Kind,
    /// Never empty: the search results are at the bottom.
    stack: Vec<Place>,
    /// The list's rows stand for items (not a "nothing found" line).
    rows_are_items: bool,
    next_request: u64,
    search_request: Option<u64>,
    open_request: Option<u64>,
    now: Option<NowPlaying>,
    /// A play request is on its way.
    loading: bool,
    paused: bool,
    volume: f32,
    quality: Quality,
    /// The login address, for Copy and Open.
    login_url: String,
}

impl State {
    fn send(&self, command: Command) {
        if let Some(engine) = &self.engine {
            engine.send(command);
        }
    }

    fn request_id(&mut self) -> u64 {
        self.next_request += 1;
        self.next_request
    }

    fn top(&self) -> &Place {
        self.stack.last().expect("the stack is never empty")
    }
}

pub fn run(config_dir: PathBuf) {
    let _ = wxdragon::main(move |_| build(config_dir.clone()));
}

fn build(config_dir: PathBuf) {
    let frame = Frame::builder().with_title(s::APP_NAME).with_size(Size::new(720, 540)).build();
    frame.set_menu_bar(menu_bar());
    frame.create_status_bar(1, 0, -1, "status");
    let ui = build_controls(frame);

    let (tx, rx) = mpsc::channel::<CoreEvent>();
    let engine = match Engine::start(config_dir, Arc::new(tx)) {
        Ok(e) => Some(e),
        Err(e) => {
            frame.show(true);
            message(&frame, &s::engine_failed(&e.to_string()));
            frame.close(true);
            return;
        }
    };
    let state = Rc::new(RefCell::new(State {
        engine,
        view: View::Starting,
        login: Login::Idle,
        results: None,
        kind: Kind::Tracks,
        stack: vec![Place { screen: Screen::Search, selection: 0 }],
        rows_are_items: false,
        next_request: 0,
        search_request: None,
        open_request: None,
        now: None,
        loading: false,
        paused: false,
        volume: 0.5,
        quality: Quality::HiResLossless,
        login_url: String::new(),
    }));

    bind(ui, &state);
    let timer = poll(ui, &state, rx);
    {
        let state = state.clone();
        ui.frame.on_close(move |event| {
            // A leaked timer firing during teardown would touch destroyed widgets.
            timer.stop();
            // Dropping the engine stops playback and waits for its threads.
            let engine = state.borrow_mut().engine.take();
            drop(engine);
            if let WindowEventData::General(event) = event {
                event.skip(true);
            }
        });
    }

    apply_view(&ui, &state.borrow());
    say(&ui, s::READY, None);
    frame.centre();
    frame.show(true);
}

fn menu_bar() -> MenuBar {
    let app = Menu::builder()
        .append_item(ID_LOG_OUT, s::MENU_LOG_OUT, s::MENU_LOG_OUT_HELP)
        .append_separator()
        .append_item(ID_EXIT, s::MENU_EXIT, s::MENU_EXIT_HELP)
        .build();
    let playback = Menu::builder()
        .append_item(ID_PAUSE, s::MENU_PAUSE, s::MENU_PAUSE_HELP)
        .append_item(ID_STOP, s::MENU_STOP, s::MENU_STOP_HELP)
        .append_separator()
        .append_item(ID_VOLUME_UP, s::MENU_VOLUME_UP, s::MENU_VOLUME_UP_HELP)
        .append_item(ID_VOLUME_DOWN, s::MENU_VOLUME_DOWN, s::MENU_VOLUME_DOWN_HELP)
        .append_item(ID_POSITION, s::MENU_POSITION, s::MENU_POSITION_HELP)
        .append_separator()
        .build();
    let mut quality = Menu::builder();
    for (i, q) in Quality::ALL_BEST_FIRST.into_iter().enumerate() {
        quality = quality.append_radio_item(ID_QUALITY + i as i32, s::quality_menu_label(q), s::MENU_QUALITY_HELP);
    }
    playback.append_submenu(quality.build(), s::MENU_QUALITY, s::MENU_QUALITY_HELP);
    let view = Menu::builder()
        .append_radio_item(ID_KIND, s::MENU_TRACKS, s::MENU_KIND_HELP)
        .append_radio_item(ID_KIND + 1, s::MENU_ALBUMS, s::MENU_KIND_HELP)
        .append_radio_item(ID_KIND + 2, s::MENU_ARTISTS, s::MENU_KIND_HELP)
        .append_radio_item(ID_KIND + 3, s::MENU_PLAYLISTS, s::MENU_KIND_HELP)
        .append_separator()
        .append_item(ID_BACK, s::MENU_BACK, s::MENU_BACK_HELP)
        .append_item(ID_SEARCH, s::MENU_SEARCH, s::MENU_SEARCH_HELP)
        .build();
    MenuBar::builder()
        .append(app, s::MENU_APP)
        .append(playback, s::MENU_PLAYBACK)
        .append(view, s::MENU_VIEW)
        .build()
}

/// Builds every control. Each label comes right before its control, so screen readers
/// name the control after it.
fn build_controls(frame: Frame) -> Ui {
    let panel = Panel::builder(&frame).with_style(PanelStyle::TabTraversal).build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let label = |text: &str| {
        let l = StaticText::builder(&panel).with_label(text).build();
        sizer.add(&l, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, PAD);
        l
    };
    let button = |text: &str| {
        let b = Button::builder(&panel).with_label(text).build();
        sizer.add(&b, 0, SizerFlag::All, PAD);
        b
    };

    // Login view.
    let intro = label(s::LOGIN_INTRO);
    let login_browser = button(s::LOGIN_BROWSER);
    let login_device = button(s::LOGIN_DEVICE);
    let steps = label("");
    let link_label = label(s::LOGIN_LINK_LABEL);
    let link = TextCtrl::builder(&panel).with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly).build();
    link.set_min_size(Size::new(-1, 60));
    sizer.add(&link, 0, SizerFlag::All | SizerFlag::Expand, PAD);
    let copy = button(s::LOGIN_COPY);
    let open = button(s::LOGIN_OPEN);
    let redirect_label = label(s::LOGIN_REDIRECT_LABEL);
    // ProcessEnter, so Enter finishes the login here rather than going anywhere else.
    let redirect = TextCtrl::builder(&panel).with_style(TextCtrlStyle::ProcessEnter).build();
    sizer.add(&redirect, 0, SizerFlag::All | SizerFlag::Expand, PAD);
    let finish = button(s::LOGIN_FINISH);
    let cancel = button(s::LOGIN_CANCEL);

    // Main view.
    let search_label = label(s::SEARCH_LABEL);
    let search = TextCtrl::builder(&panel).with_style(TextCtrlStyle::ProcessEnter).build();
    sizer.add(&search, 0, SizerFlag::All | SizerFlag::Expand, PAD);
    let kind_label = label(s::KIND_LABEL);
    let kind = Choice::builder(&panel).with_choices(s::KINDS.iter().map(|k| (*k).to_owned()).collect()).build();
    kind.set_selection(0);
    sizer.add(&kind, 0, SizerFlag::All | SizerFlag::Expand, PAD);
    let results_label = label(s::RESULTS_LABEL);
    let results = ListBox::builder(&panel).build();
    sizer.add(&results, 1, SizerFlag::All | SizerFlag::Expand, PAD);
    let now_label = label(s::NOW_PLAYING_LABEL);
    // Multi-line, so Tab reaches it although it's read-only; no wrapping, so each fact
    // stays on one line for the arrow keys.
    let now = TextCtrl::builder(&panel)
        .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly | TextCtrlStyle::DontWrap)
        .build();
    now.set_min_size(Size::new(-1, 90));
    now.change_value(s::NOTHING_PLAYING);
    sizer.add(&now, 0, SizerFlag::All | SizerFlag::Expand, PAD);

    // Shown in both views. Announcements go through it.
    let status = label("");
    live_region::set_live_region(&status);

    panel.set_sizer(sizer, true);
    let outer = BoxSizer::builder(Orientation::Vertical).build();
    outer.add(&panel, 1, SizerFlag::Expand, 0);
    frame.set_sizer(outer, true);

    Ui {
        frame,
        panel,
        status,
        intro,
        login_browser,
        login_device,
        steps,
        link_label,
        link,
        copy,
        open,
        redirect_label,
        redirect,
        finish,
        cancel,
        search_label,
        search,
        kind_label,
        kind,
        results_label,
        results,
        now_label,
        now,
    }
}

/// Shows the controls of the current view (and login step), moving the focus first if it
/// is about to be hidden.
fn apply_view(ui: &Ui, st: &State) {
    let login = st.view == View::Login;
    let main = st.view == View::Main;
    let idle = login && st.login == Login::Idle;
    let link = login && matches!(st.login, Login::Browser | Login::Finishing | Login::Device);
    let paste = login && matches!(st.login, Login::Browser | Login::Finishing);
    let pairs: [(&dyn WxWidget, bool); 21] = [
        (&ui.intro, idle),
        (&ui.login_browser, idle),
        (&ui.login_device, idle),
        (&ui.steps, link),
        (&ui.link_label, link),
        (&ui.link, link),
        (&ui.copy, link),
        (&ui.open, link),
        (&ui.redirect_label, paste),
        (&ui.redirect, paste),
        (&ui.finish, paste),
        (&ui.cancel, link || (login && st.login == Login::Waiting)),
        (&ui.search_label, main),
        (&ui.search, main),
        (&ui.kind_label, main),
        (&ui.kind, main),
        (&ui.results_label, main),
        (&ui.results, main),
        (&ui.now_label, main),
        (&ui.now, main),
        (&ui.status, true),
    ];
    for (w, shown) in pairs {
        if shown {
            w.show(true);
        }
    }
    for (w, shown) in pairs {
        if !shown {
            w.show(false);
        }
    }
    ui.finish.enable(st.login != Login::Finishing);
    if let Some(bar) = ui.frame.get_menu_bar() {
        for id in [ID_PAUSE, ID_STOP, ID_VOLUME_UP, ID_VOLUME_DOWN, ID_POSITION, ID_BACK, ID_SEARCH, ID_LOG_OUT] {
            bar.enable_item(id, main);
        }
        for i in 0..4 {
            bar.enable_item(ID_KIND + i, main);
        }
    }
    ui.panel.layout();
}

/// Shows `text` on the status line and in the status bar, and speaks it when `priority`
/// is given.
fn say(ui: &Ui, text: &str, priority: Option<Priority>) {
    ui.status.set_label(text);
    ui.status.wrap(ui.panel.get_size().width.max(200) - 2 * PAD);
    ui.frame.set_status_text(text, 0);
    ui.panel.layout();
    if let Some(p) = priority {
        live_region::announce_with_priority(ui.status, text, p);
    }
    tracing::info!("status: {text}");
}

fn message(parent: &dyn WxWidget, text: &str) {
    MessageDialog::builder(parent, text, s::ERROR_TITLE)
        .with_style(MessageDialogStyle::OK | MessageDialogStyle::IconError)
        .build()
        .show_modal();
}

fn bind(ui: Ui, state: &Rc<RefCell<State>>) {
    {
        let state = state.clone();
        ui.frame.on_menu(move |event: Event| {
            let id = event.get_id();
            match id {
                ID_LOG_OUT => log_out(&ui, &state),
                ID_EXIT => {
                    ui.frame.close(true);
                }
                ID_PAUSE => toggle_pause(&ui, &state),
                ID_STOP => stop(&ui, &state),
                ID_VOLUME_UP => change_volume(&ui, &state, VOLUME_STEP),
                ID_VOLUME_DOWN => change_volume(&ui, &state, -VOLUME_STEP),
                ID_POSITION => {
                    let st = state.borrow();
                    if st.now.is_some() {
                        st.send(Command::QueryPosition);
                    } else {
                        say(&ui, s::NOTHING_PLAYING_SPOKEN, Some(Priority::High));
                    }
                }
                ID_BACK => go_back(&ui, &state),
                ID_SEARCH => {
                    ui.search.set_focus();
                    ui.search.select_all();
                }
                _ if (ID_KIND..ID_KIND + 4).contains(&id) => {
                    set_kind(&ui, &state, Kind::ALL[(id - ID_KIND) as usize]);
                }
                _ if (ID_QUALITY..ID_QUALITY + 4).contains(&id) => {
                    let q = Quality::ALL_BEST_FIRST[(id - ID_QUALITY) as usize];
                    let mut st = state.borrow_mut();
                    st.quality = q;
                    st.send(Command::SetQuality(q));
                    drop(st);
                    say(&ui, &s::quality_set(q), Some(Priority::Medium));
                }
                _ => event.skip(true),
            }
        });
    }

    // Login view.
    {
        let state = state.clone();
        ui.login_browser.on_click(move |_| {
            let mut st = state.borrow_mut();
            st.login = Login::Waiting;
            st.send(Command::LoginWithBrowser);
            ui.cancel.set_focus();
            apply_view(&ui, &st);
            drop(st);
            say(&ui, s::LOGIN_WAITING_BROWSER, None);
        });
    }
    {
        let state = state.clone();
        ui.login_device.on_click(move |_| {
            let mut st = state.borrow_mut();
            st.login = Login::Waiting;
            st.send(Command::LoginWithDeviceCode);
            ui.cancel.set_focus();
            apply_view(&ui, &st);
            drop(st);
            say(&ui, s::LOGIN_WAITING_DEVICE, None);
        });
    }
    {
        let state = state.clone();
        ui.copy.on_click(move |_| {
            let url = state.borrow().login_url.clone();
            let copied = copy_text(&url);
            say(&ui, if copied { s::LOGIN_COPIED } else { s::LOGIN_COPY_FAILED }, Some(Priority::High));
        });
    }
    {
        let state = state.clone();
        ui.open.on_click(move |_| {
            let url = state.borrow().login_url.clone();
            if !wxdragon::utils::launch_default_browser(&url, wxdragon::utils::BrowserLaunchFlags::Default) {
                say(&ui, s::LOGIN_OPEN_FAILED, Some(Priority::High));
            }
        });
    }
    {
        let state = state.clone();
        ui.finish.on_click(move |_| finish_login(&ui, &state));
    }
    {
        let state = state.clone();
        ui.redirect.on_key_down(move |event| {
            if let WindowEventData::Keyboard(key) = &event
                && matches!(key.get_key_code(), Some(WXK_RETURN | WXK_NUMPAD_ENTER))
            {
                key.event.skip(false);
                finish_login(&ui, &state);
                return;
            }
            event.skip(true);
        });
    }
    {
        let state = state.clone();
        ui.cancel.on_click(move |_| {
            let mut st = state.borrow_mut();
            st.send(Command::CancelLogin);
            st.login = Login::Idle;
            ui.login_browser.set_focus();
            apply_view(&ui, &st);
            drop(st);
            say(&ui, "", None);
        });
    }

    // Main view.
    {
        let state = state.clone();
        ui.search.on_key_down(move |event| {
            if let WindowEventData::Keyboard(key) = &event {
                match key.get_key_code() {
                    Some(WXK_RETURN | WXK_NUMPAD_ENTER) => {
                        key.event.skip(false);
                        submit_search(&ui, &state);
                        return;
                    }
                    Some(WXK_DOWN) => {
                        key.event.skip(false);
                        ui.results.set_focus();
                        return;
                    }
                    _ => {}
                }
            }
            event.skip(true);
        });
    }
    {
        let state = state.clone();
        ui.kind.on_selection_changed(move |_| {
            if let Some(i) = ui.kind.get_selection() {
                set_kind(&ui, &state, Kind::ALL[i as usize]);
            }
        });
    }
    {
        let state = state.clone();
        ui.results.on_item_double_clicked(move |_| activate(&ui, &state));
    }
    {
        let state = state.clone();
        ui.results.on_selection_changed(move |_| {
            if let Some(i) = ui.results.get_selection()
                && let Ok(mut st) = state.try_borrow_mut()
                && let Some(top) = st.stack.last_mut()
            {
                top.selection = i;
            }
        });
    }
    {
        // Enter never reaches a list box's own key handler (the dialog navigation takes
        // it), but CHAR_HOOK sees real key presses first.
        let state = state.clone();
        ui.frame.on_char_hook(move |event| {
            if let WindowEventData::Keyboard(key) = &event
                && ui.results.has_focus()
                && !key.control_down()
                && !key.alt_down()
            {
                match key.get_key_code() {
                    Some(WXK_RETURN | WXK_NUMPAD_ENTER) => {
                        key.event.skip(false);
                        activate(&ui, &state);
                        return;
                    }
                    Some(WXK_BACK) => {
                        key.event.skip(false);
                        go_back(&ui, &state);
                        return;
                    }
                    _ => {}
                }
            }
            event.skip(true);
        });
    }
}

/// Drains the engine's events on the GUI thread, where widgets may be touched.
fn poll(ui: Ui, state: &Rc<RefCell<State>>, rx: Receiver<CoreEvent>) -> &'static Timer<Frame> {
    let timer: &'static Timer<Frame> = Box::leak(Box::new(Timer::new(&ui.frame)));
    let state = state.clone();
    // A modal opened while handling an event runs its own loop, in which this timer still
    // ticks. Events wait until it closes.
    let busy = Rc::new(Cell::new(false));
    timer.on_tick(move |_| {
        if busy.replace(true) {
            return;
        }
        while let Ok(event) = rx.try_recv() {
            handle(&ui, &state, event);
        }
        busy.set(false);
    });
    timer.start(POLL_MS, false);
    timer
}

fn handle(ui: &Ui, state: &Rc<RefCell<State>>, event: CoreEvent) {
    tracing::debug!("event {event:?}");
    match event {
        CoreEvent::NeedsCredentials { path } => {
            let answer = MessageDialog::builder(&ui.frame, &s::needs_credentials(&path.display().to_string()), s::APP_NAME)
                .with_style(MessageDialogStyle::YesNo | MessageDialogStyle::IconQuestion)
                .build()
                .show_modal();
            if answer == ID_YES {
                state.borrow().send(Command::UseTidlersCredentials);
            } else {
                ui.frame.close(true);
            }
        }
        CoreEvent::Ready { settings, account } => {
            let mut st = state.borrow_mut();
            st.volume = settings.volume;
            st.quality = settings.quality;
            if let Some(bar) = ui.frame.get_menu_bar() {
                let i = Quality::ALL_BEST_FIRST.iter().position(|q| *q == settings.quality).unwrap_or(0);
                bar.check_item(ID_QUALITY + i as i32, true);
            }
            match account {
                Some(a) => {
                    st.view = View::Main;
                    apply_view(ui, &st);
                    fill_list(ui, &mut st);
                    ui.search.set_focus();
                    drop(st);
                    say(ui, &s::logged_in(a.username.as_deref(), a.subscription.as_deref(), a.kind), None);
                }
                None => {
                    st.view = View::Login;
                    st.login = Login::Idle;
                    apply_view(ui, &st);
                    ui.login_browser.set_focus();
                    drop(st);
                    say(ui, s::LOGIN_INTRO, None);
                }
            }
        }
        CoreEvent::BrowserLogin { url } => {
            let mut st = state.borrow_mut();
            if st.login != Login::Waiting {
                return;
            }
            st.login = Login::Browser;
            st.login_url = url.clone();
            ui.link.change_value(&url);
            ui.steps.set_label(s::LOGIN_BROWSER_STEPS);
            ui.redirect.change_value("");
            apply_view(ui, &st);
            ui.steps.wrap(ui.panel.get_size().width.max(200) - 2 * PAD);
            ui.open.set_focus();
            ui.panel.layout();
            drop(st);
            say(ui, s::LOGIN_BROWSER_STARTED, Some(Priority::Low));
        }
        CoreEvent::DeviceLogin { url, code } => {
            let mut st = state.borrow_mut();
            if st.login != Login::Waiting {
                return;
            }
            st.login = Login::Device;
            st.login_url = url.clone();
            ui.link.change_value(&url);
            ui.steps.set_label(&s::login_device_steps(&code));
            apply_view(ui, &st);
            ui.steps.wrap(ui.panel.get_size().width.max(200) - 2 * PAD);
            ui.open.set_focus();
            ui.panel.layout();
            drop(st);
            say(ui, &s::login_device_started(&code), Some(Priority::Low));
        }
        CoreEvent::LoggedIn(a) => {
            let mut st = state.borrow_mut();
            st.view = View::Main;
            st.login = Login::Idle;
            st.login_url.clear();
            ui.search.set_focus();
            apply_view(ui, &st);
            fill_list(ui, &mut st);
            drop(st);
            say(ui, &s::logged_in(a.username.as_deref(), a.subscription.as_deref(), a.kind), Some(Priority::Medium));
        }
        CoreEvent::LoggedOut => {
            let mut st = state.borrow_mut();
            st.view = View::Login;
            st.login = Login::Idle;
            st.results = None;
            st.stack.truncate(1);
            st.now = None;
            st.loading = false;
            ui.now.change_value(s::NOTHING_PLAYING);
            ui.frame.set_title(&s::window_title(None));
            ui.login_browser.set_focus();
            apply_view(ui, &st);
            drop(st);
            say(ui, s::LOGGED_OUT, Some(Priority::Medium));
        }
        CoreEvent::SearchDone { request, results } => {
            let mut st = state.borrow_mut();
            if st.search_request != Some(request) {
                return;
            }
            st.search_request = None;
            let summary = s::search_done(&results);
            st.results = Some(results);
            st.stack.clear();
            st.stack.push(Place { screen: Screen::Search, selection: 0 });
            fill_list(ui, &mut st);
            drop(st);
            say(ui, &summary, Some(Priority::Medium));
        }
        CoreEvent::Opened { request, container, tracks } => {
            let mut st = state.borrow_mut();
            if st.open_request != Some(request) {
                return;
            }
            st.open_request = None;
            let summary = s::opened(&container, tracks.len());
            st.stack.push(Place { screen: Screen::Container { container, tracks }, selection: 0 });
            fill_list(ui, &mut st);
            drop(st);
            say(ui, &summary, Some(Priority::Low));
        }
        CoreEvent::Loading(track) => {
            state.borrow_mut().loading = true;
            say(ui, &s::loading(&track), None);
        }
        CoreEvent::Playing(now) => {
            let mut st = state.borrow_mut();
            st.loading = false;
            st.paused = false;
            ui.now.change_value(&s::now_playing_text(&now, false));
            ui.frame.set_title(&s::window_title(Some(&now)));
            let spoken = s::now_playing_spoken(&now);
            st.now = Some(now);
            drop(st);
            say(ui, &spoken, Some(Priority::Medium));
        }
        CoreEvent::Paused(paused) => {
            let mut st = state.borrow_mut();
            st.paused = paused;
            if let Some(now) = &st.now {
                ui.now.change_value(&s::now_playing_text(now, paused));
            }
            drop(st);
            say(ui, if paused { s::PAUSED } else { s::RESUMED }, Some(Priority::High));
        }
        CoreEvent::Stopped => {
            end_track(ui, state);
            say(ui, s::STOPPED, Some(Priority::High));
        }
        CoreEvent::Finished(track) => {
            end_track(ui, state);
            say(ui, &s::finished(&track), Some(Priority::Low));
        }
        CoreEvent::Position { secs, duration } => match secs {
            Some(secs) => say(ui, &s::position(secs, duration), Some(Priority::High)),
            None => say(ui, s::NOTHING_PLAYING_SPOKEN, Some(Priority::High)),
        },
        CoreEvent::Failed(failure) => failed(ui, state, &failure),
    }
}

fn end_track(ui: &Ui, state: &Rc<RefCell<State>>) {
    let mut st = state.borrow_mut();
    st.now = None;
    st.paused = false;
    ui.now.change_value(s::NOTHING_PLAYING);
    ui.frame.set_title(&s::window_title(None));
}

fn failed(ui: &Ui, state: &Rc<RefCell<State>>, failure: &Failure) {
    let mut st = state.borrow_mut();
    match failure {
        Failure::Login(_) => match st.login {
            Login::Finishing => {
                st.login = Login::Browser;
                apply_view(ui, &st);
                ui.redirect.set_focus();
                ui.redirect.select_all();
            }
            Login::Device | Login::Waiting => {
                st.login = Login::Idle;
                ui.login_browser.set_focus();
                apply_view(ui, &st);
            }
            _ => {}
        },
        Failure::Search(_) => st.search_request = None,
        Failure::Open(_) => st.open_request = None,
        Failure::Play { .. } => st.loading = false,
        Failure::Audio(_) => {
            drop(st);
            end_track(ui, state);
            st = state.borrow_mut();
        }
        _ => {}
    }
    drop(st);
    say(ui, &s::failure(failure), Some(Priority::High));
}

fn finish_login(ui: &Ui, state: &Rc<RefCell<State>>) {
    let mut st = state.borrow_mut();
    if st.login != Login::Browser {
        return;
    }
    let address = ui.redirect.get_value().trim().to_owned();
    if address.is_empty() {
        drop(st);
        ui.redirect.set_focus();
        say(ui, s::LOGIN_PASTE_FIRST, Some(Priority::High));
        return;
    }
    st.login = Login::Finishing;
    st.send(Command::FinishBrowserLogin(address));
    apply_view(ui, &st);
    drop(st);
    say(ui, s::LOGIN_WORKING, Some(Priority::Low));
}

fn log_out(ui: &Ui, state: &Rc<RefCell<State>>) {
    let answer = MessageDialog::builder(&ui.frame, s::CONFIRM_LOG_OUT, s::APP_NAME)
        .with_style(MessageDialogStyle::YesNo | MessageDialogStyle::NoDefault | MessageDialogStyle::IconQuestion)
        .build()
        .show_modal();
    if answer == ID_YES {
        state.borrow().send(Command::LogOut);
    }
}

fn submit_search(ui: &Ui, state: &Rc<RefCell<State>>) {
    let query = ui.search.get_value().trim().to_owned();
    if query.is_empty() {
        return;
    }
    let mut st = state.borrow_mut();
    let request = st.request_id();
    st.search_request = Some(request);
    st.send(Command::Search { request, query });
    drop(st);
    say(ui, s::SEARCHING, None);
}

fn set_kind(ui: &Ui, state: &Rc<RefCell<State>>, kind: Kind) {
    let mut st = state.borrow_mut();
    if st.view != View::Main {
        return;
    }
    st.kind = kind;
    st.stack.truncate(1);
    if let Some(top) = st.stack.last_mut() {
        top.selection = 0;
    }
    st.open_request = None;
    ui.kind.set_selection(kind.index() as u32);
    if let Some(bar) = ui.frame.get_menu_bar() {
        bar.check_item(ID_KIND + kind.index() as i32, true);
    }
    fill_list(ui, &mut st);
}

fn go_back(ui: &Ui, state: &Rc<RefCell<State>>) {
    let mut st = state.borrow_mut();
    st.open_request = None;
    if st.stack.len() > 1 {
        st.stack.pop();
        fill_list(ui, &mut st);
    } else {
        drop(st);
        say(ui, s::NOTHING_TO_GO_BACK_TO, Some(Priority::Medium));
    }
}

/// Fills the results list from the screen on top of the stack.
fn fill_list(ui: &Ui, st: &mut State) {
    let (label, rows, items): (String, Vec<String>, bool) = match &st.top().screen {
        Screen::Search => {
            let label = s::results_label(st.kind.index());
            match &st.results {
                None => (label, vec![s::NOT_YET_SEARCHED.to_owned()], false),
                Some(r) => {
                    let (rows, empty): (Vec<String>, &str) = match st.kind {
                        Kind::Tracks => (r.tracks.iter().map(|t| s::track_row(t, false)).collect(), s::NO_TRACKS),
                        Kind::Albums => (r.albums.iter().map(s::album_row).collect(), s::NO_ALBUMS),
                        Kind::Artists => (r.artists.iter().map(s::artist_row).collect(), s::NO_ARTISTS),
                        Kind::Playlists => (r.playlists.iter().map(s::playlist_row).collect(), s::NO_PLAYLISTS),
                    };
                    if rows.is_empty() { (label, vec![empty.to_owned()], false) } else { (label, rows, true) }
                }
            }
        }
        Screen::Container { container, tracks } => {
            let numbered = matches!(container, Container::Album(_));
            let rows: Vec<String> = tracks.iter().map(|t| s::track_row(t, numbered)).collect();
            let label = s::container_label(container);
            if rows.is_empty() { (label, vec![s::EMPTY_CONTAINER.to_owned()], false) } else { (label, rows, true) }
        }
    };
    st.rows_are_items = items;
    ui.results_label.set_label(&label);
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    ui.results.set_items(&refs);
    let selection = st.top().selection.min(rows.len().saturating_sub(1) as u32);
    ui.results.set_selection(selection, true);
    ui.panel.layout();
}

/// Enter on a row: play a track, or open an album, artist or playlist.
fn activate(ui: &Ui, state: &Rc<RefCell<State>>) {
    let Some(index) = ui.results.get_selection() else { return };
    let index = index as usize;
    let mut st = state.borrow_mut();
    if !st.rows_are_items {
        return;
    }
    enum Action {
        Play(TrackItem),
        Open(Container),
    }
    let action = match &st.top().screen {
        Screen::Container { tracks, .. } => tracks.get(index).cloned().map(Action::Play),
        Screen::Search => st.results.as_ref().and_then(|r| match st.kind {
            Kind::Tracks => r.tracks.get(index).cloned().map(Action::Play),
            Kind::Albums => r.albums.get(index).cloned().map(|a| Action::Open(Container::Album(a))),
            Kind::Artists => r.artists.get(index).cloned().map(|a| Action::Open(Container::Artist(a))),
            Kind::Playlists => r.playlists.get(index).cloned().map(|p| Action::Open(Container::Playlist(p))),
        }),
    };
    match action {
        Some(Action::Play(track)) => st.send(Command::Play(track)),
        Some(Action::Open(container)) => {
            let request = st.request_id();
            st.open_request = Some(request);
            let text = s::opening(&container);
            st.send(Command::Open { request, container });
            drop(st);
            say(ui, &text, None);
        }
        None => {}
    }
}

fn toggle_pause(ui: &Ui, state: &Rc<RefCell<State>>) {
    let st = state.borrow();
    if st.now.is_some() {
        st.send(Command::TogglePause);
    } else {
        drop(st);
        say(ui, s::NOTHING_PLAYING_SPOKEN, Some(Priority::High));
    }
}

fn stop(ui: &Ui, state: &Rc<RefCell<State>>) {
    let mut st = state.borrow_mut();
    if st.now.is_some() || st.loading {
        st.loading = false;
        st.send(Command::Stop);
    } else {
        drop(st);
        say(ui, s::NOTHING_PLAYING_SPOKEN, Some(Priority::High));
    }
}

fn change_volume(ui: &Ui, state: &Rc<RefCell<State>>, delta: f32) {
    let mut st = state.borrow_mut();
    // Whole steps, so repeated changes don't drift.
    let steps = ((st.volume + delta) / VOLUME_STEP).round();
    let v = (steps * VOLUME_STEP).clamp(0.0, 1.0);
    st.volume = v;
    st.send(Command::SetVolume(v));
    drop(st);
    say(ui, &s::volume(v), Some(Priority::Medium));
}

fn copy_text(text: &str) -> bool {
    let clipboard = Clipboard::get();
    if !clipboard.open() {
        return false;
    }
    let mut data = TextDataObject::new(text);
    let ok = clipboard.set_data(&mut data);
    clipboard.close();
    ok
}
