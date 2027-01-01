//! The app: what is open, and what each thing the user does leads to. It lives on the ui thread;
//! connections and requests run on the runtime and post back to it.

use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fmt::Display,
    path::Path,
    sync::LazyLock,
    time::{Duration, Instant},
};

use shiver_core::{
    limit::Joins,
    links::{self, Decision},
    login,
    model::NotifyLevel,
    origin::{is_same_origin, normalize_origin},
    probe::{self, ServerInfo},
    store::Store,
};
use slint::{ComponentHandle, SharedString, Timer};
use tokio::{runtime::Runtime, sync::mpsc};
use url::Url;
use zeroize::Zeroizing;

use crate::{
    html::compose,
    look::presets,
    net::{self, Account, Command, Place, Status, Update},
    pictures::{Pictures, Pixels},
    proto::{Author, Event},
    screen::Screen,
    secrets::{self, Secret, SecretString},
    state::{Entry, Inbox, Registry, Server, Target, find},
    ui::{self, Act, Sheet, Ui, View},
};

type Error = shiver_core::Error;

/// Sharkord's own limit on a message.
const MAX_MESSAGE: usize = 10_000;
/// How often others are told the user is typing.
const TYPING_EVERY: Duration = Duration::from_secs(3);

/// Offered first on a message. Sharkord names emoji as GitHub does.
pub const FACES: [&str; 6] = ["+1", "heart", "joy", "tada", "eyes", "fire"];

static RUNTIME: LazyLock<Runtime> = LazyLock::new(|| {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("threads can be started")
});
static JOINS: LazyLock<Joins> = LazyLock::new(Joins::default);

thread_local! {
    /// Where the mouse last was in the window: menus open there.
    static CURSOR: Cell<(f32, f32)> = const { Cell::new((0.0, 0.0)) };
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `act` on the app. Ui thread only.
fn with(act: impl FnOnce(&mut App)) {
    APP.with(|app| match app.try_borrow_mut() {
        Ok(mut app) => {
            if let Some(app) = app.as_mut() {
                act(app);
            }
        }
        Err(_) => log::error!("something was done from within something else, and dropped"),
    });
}

/// Runs `act` on the app, from any thread.
pub fn post(act: impl FnOnce(&mut App) + Send + 'static) {
    // fails only once the event loop is gone, and the app with it
    let _ = slint::invoke_from_event_loop(move || with(act));
}

/// What the message box is doing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    New,
    Reply { message: i64, name: String },
    /// `kept`: what was in the box before
    Edit { message: i64, kept: String },
}

/// What the sheet on show is about.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum About {
    #[default]
    Nothing,
    Server(String),
    /// choosing a folder for a server
    Folders(String),
    Folder(String),
    Channel(String, i64),
    Message(String, Place, i64),
    Link { entry: String, url: Url, site: String },
    SignIn(String),
    NewFolder(String, String),
    RenameFolder(String),
    Emoji(String, i64),
    Remove(String),
    Delete(String, i64),
}

pub struct App {
    pub window: ui::App,
    pub screen: Screen,
    pub store: Store<Registry>,
    pub servers: HashMap<String, Server>,
    pub inbox: Inbox,
    pub pictures: Pictures,
    /// the server on show, and the conversation open on it
    pub entry: Option<String>,
    pub place: Option<Place>,
    pub view: View,
    /// on a phone, the conversation covers the lists
    pub front: bool,
    /// the sidebar lists the server's conversations instead of its channels
    pub sidebar_dms: bool,
    pub members_shown: bool,
    /// categories the user shut, for as long as the app runs
    pub shut: HashSet<(String, i64)>,
    pub mode: Mode,
    links: HashMap<String, mpsc::UnboundedSender<Command>>,
    /// which connection of an entry is the current one: a replaced one may still have things to say
    generations: HashMap<String, u64>,
    /// where the user left each server
    left: HashMap<String, Place>,
    drafts: HashMap<(String, Place), String>,
    about: About,
    /// counts sheets, so what was started from a closed one is known to be unwanted
    sheets: u64,
    focused: bool,
    typed: Option<Instant>,
    drawing: bool,
    toast: Timer,
    /// draws again each minute, for times that say how long ago
    minute: Timer,
}

// --- starting -------------------------------------------------------------------------------------

/// Opens the app on the registry in `dir`, and runs until its window closes.
pub fn run(dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let store = Store::load(dir)?;
    let window = ui::App::new()?;
    let screen = Screen::new(&window);

    APP.with(|app| {
        *app.borrow_mut() = Some(App {
            window: window.clone_strong(),
            screen,
            store,
            servers: HashMap::new(),
            inbox: Inbox::default(),
            pictures: Pictures::default(),
            entry: None,
            place: None,
            view: View::Welcome,
            front: false,
            sidebar_dms: false,
            members_shown: true,
            shut: HashSet::new(),
            mode: Mode::New,
            links: HashMap::new(),
            generations: HashMap::new(),
            left: HashMap::new(),
            drafts: HashMap::new(),
            about: About::Nothing,
            sheets: 0,
            focused: true,
            typed: None,
            drawing: false,
            toast: Timer::default(),
            minute: Timer::default(),
        });
    });
    wire(&window);
    with(|app| {
        let entries: Vec<String> =
            app.store.registry().ordered().iter().map(|entry| entry.id.clone()).collect();

        app.entry = entries.first().cloned();

        for entry in entries {
            app.connect(&entry, None);
        }

        app.minute.start(slint::TimerMode::Repeated, Duration::from_secs(60), || with(App::draw));
        app.draw();
    });

    #[cfg(not(target_os = "android"))]
    {
        use slint::winit_030::{EventResult, WinitWindowAccessor, winit::event::{ElementState, MouseButton, WindowEvent}};

        window.window().on_winit_window_event(|window, event| {
            match event {
                WindowEvent::CursorMoved { position, .. } => {
                    let at = position.to_logical::<f32>(window.scale_factor().into());

                    CURSOR.set((at.x, at.y));
                }
                WindowEvent::Focused(focused) => {
                    let focused = *focused;

                    post(move |app| app.focus(focused));
                }
                // caught here because a message's text would keep it
                WindowEvent::MouseInput {
                    state: ElementState::Pressed,
                    button: MouseButton::Right,
                    ..
                } => post(|app| {
                    let hovered = app.ui().get_hovered();

                    if hovered != 0 && app.ui().get_sheet() == Sheet::None {
                        app.message_menu(hovered.into());
                    }
                }),
                _ => {}
            }

            EventResult::Propagate
        });
    }

    let ended = window.run();

    // before the thread's own storage goes, which the window's is part of
    drop(APP.with(|app| app.borrow_mut().take()));

    Ok(ended?)
}

fn wire(window: &ui::App) {
    let act = window.global::<Act>();

    act.on_tile(|id| with(|app| app.tile(&id)));
    act.on_tile_menu(|id| with(|app| app.tile_menu(&id)));
    act.on_channel(|id| with(|app| app.channel(id.into())));
    act.on_channel_menu(|id| with(|app| app.channel_menu(id.into())));
    act.on_section(|id| with(|app| app.section(id.into())));
    act.on_toggle_dms(|| with(|app| {
        app.sidebar_dms = !app.sidebar_dms;
        app.draw();
    }));
    act.on_toggle_members(|| with(|app| {
        app.members_shown = !app.members_shown;
        app.draw();
    }));
    act.on_member(|id| with(|app| app.member(id.into())));
    act.on_message_act(|id, what| with(|app| {
        if let Some((entry, place)) = app.entry.clone().zip(app.place) {
            app.choose_for_message(&entry, place, id.into(), &what);
        }
    }));
    act.on_lead(|key| with(|app| app.go(&key)));
    act.on_show(|view| with(|app| app.show(view)));
    act.on_back(|| with(App::back));
    act.on_send(|| with(App::send));
    act.on_typed(|| with(App::typed));
    act.on_cancel_mode(|| with(App::cancel_mode));
    act.on_older(|| with(App::older));
    act.on_retry(|| with(App::refresh));
    act.on_message_menu(|id| with(|app| app.message_menu(id.into())));
    act.on_react(|id, code| with(|app| app.react(id.into(), &code)));
    act.on_open_thread(|id| with(|app| app.thread(id.into())));
    act.on_link(|url| with(|app| app.link(&url)));
    act.on_attachment(|url| with(|app| app.attachment(&url)));
    act.on_add(|| with(App::add));
    act.on_check_and_add(|address, identity, password, keep| {
        with(|app| app.check_and_add(&address, &identity, &password, keep));
    });
    act.on_sign_in(|| with(|app| {
        if let Some(entry) = app.entry.clone() {
            app.ask_password(&entry);
        }
    }));
    act.on_sign_in_with(|password, keep| with(|app| app.sign_in(&password, keep)));
    act.on_choose(|id| with(|app| app.choose(&id)));
    act.on_prompted(|value| with(|app| app.prompted(&value)));
    act.on_link_answer(|open, always| with(|app| app.link_answer(open, always)));
    act.on_close_sheet(|| with(App::close_sheet));
    act.on_switcher(|| with(App::switcher));
    act.on_search(|text| with(|app| app.search(&text)));
    act.on_copy(|text| with(|app| app.copy(&text)));
    act.on_toggle_notifications(|| with(|app| {
        app.edit(|registry| {
            registry.settings.notifications = !registry.settings.notifications;

            Ok(())
        });
    }));
    act.on_look(|id| with(|app| {
        if let Some(preset) = presets().into_iter().find(|preset| preset.id == id.as_str()) {
            app.edit(|registry| {
                registry.settings.colors = preset.colors;

                Ok(())
            });
        }
    }));
    act.on_colours(|ground, accent| with(|app| app.colours(&ground, &accent)));
    act.on_clear_inbox(|| with(|app| {
        app.inbox.notices.clear();
        app.draw();
    }));
    act.on_open_in_browser(|| with(|app| {
        if let Some(entry) = app.entry.clone() {
            app.browse_server(&entry);
        }
    }));
}

impl App {
    pub fn ui(&self) -> Ui<'_> {
        self.window.global::<Ui>()
    }

    pub fn narrow(&self) -> bool {
        self.window.get_narrow()
    }

    /// Draws soon: many things in one moment (a join, a busy channel) are drawn once.
    pub fn draw(&mut self) {
        if !self.drawing {
            self.drawing = true;
            Timer::single_shot(Duration::from_millis(16), || {
                with(|app| {
                    app.drawing = false;
                    app.render();
                });
            });
        }
    }

    /// Something short at the bottom of the window.
    pub fn say(&mut self, text: impl Display) {
        self.ui().set_toast(text.to_string().into());
        self.toast.start(slint::TimerMode::SingleShot, Duration::from_secs(5), || {
            with(|app| app.ui().set_toast(SharedString::new()));
        });
    }

    fn edit(&mut self, edit: impl FnOnce(&mut Registry) -> Result<(), Error>) -> bool {
        let done = self.store.edit(edit);

        if let Err(error) = &done {
            self.say(error);
        }

        self.draw();

        done.is_ok()
    }

    fn entry_of(&self, id: &str) -> Option<Entry> {
        self.store.registry().server(id).cloned()
    }

    fn muted(&self, entry: &str) -> HashSet<i64> {
        self.store.registry().muted_for(entry).into_iter().collect()
    }

    fn command(&self, entry: &str, command: Command) {
        if let Some(link) = self.links.get(entry) {
            // refused only by a connection that ended, whose status says so
            let _ = link.send(command);
        }
    }

    fn focus(&mut self, focused: bool) {
        self.focused = focused;

        if focused {
            for (entry, server) in &self.servers {
                if matches!(server.status, Status::Offline(_)) {
                    self.command(entry, Command::Wake);
                }
            }

            self.mark_open_read();
            self.draw();
        }
    }

    // --- connections ------------------------------------------------------------------------------

    /// (Re)connects an entry; the connection it had ends as its commands are dropped.
    fn connect(&mut self, id: &str, session: Option<SecretString>) {
        let Some(entry) = self.entry_of(id) else {
            return;
        };
        let server = self.servers.entry(id.to_string()).or_default();

        if entry.signed_out {
            server.status = Status::SignedOut("Signed out".into());

            return;
        }

        server.status = Status::Connecting;

        let (commands, receive) = mpsc::unbounded_channel();
        let generation = self.generations.entry(id.to_string()).or_default();

        *generation += 1;

        let generation = *generation;
        let id = id.to_string();
        let account = Account {
            entry: id.clone(),
            origin: entry.origin,
            identity: entry.identity,
            session,
        };

        self.links.insert(id.clone(), commands);
        RUNTIME.spawn(net::run(account, &JOINS, receive, move |update| {
            let id = id.clone();

            post(move |app| {
                if app.generations.get(&id) == Some(&generation) {
                    app.update(&id, update);
                }
            });
        }));
    }

    fn disconnect(&mut self, id: &str) {
        self.links.remove(id);

        if let Some(generation) = self.generations.get_mut(id) {
            *generation += 1;
        }
    }

    fn update(&mut self, id: &str, update: Update) {
        let Some(server) = self.servers.get_mut(id) else {
            return;
        };
        let open = self.place.filter(|_| self.entry.as_deref() == Some(id));

        match update {
            Update::Status(status) => server.status = status,
            Update::Joined(snapshot) => {
                let mutes = snapshot.mutes.clone();

                server.joined(*snapshot);

                if let Some(mutes) = mutes {
                    self.edit(|registry| {
                        registry.set_muted_for(id, mutes);

                        Ok(())
                    });
                }

                self.learn(id);

                match open {
                    Some(_) => self.refresh(),
                    None if self.entry.as_deref() == Some(id) && self.view == View::Welcome => {
                        self.first_channel();
                    }
                    None => {}
                }
            }
            Update::Event(event) => self.event(id, event),
            Update::History { place, page, fresh } => {
                let timeline = server.timelines.entry(place).or_default();
                let first = fresh && timeline.messages.is_empty();

                timeline.page(page, fresh);

                if open == Some(place) && first {
                    self.to_end();
                }
            }
            Update::HistoryFailed { place, reason } => {
                let timeline = server.timelines.entry(place).or_default();

                timeline.loading = false;
                timeline.error = Some(reason);
            }
            Update::NotSent { place, draft, reason } => {
                self.give_back(id, place, draft);
                self.say(format!("Not sent: {reason}"));
            }
            Update::DmOpened(channel) => {
                self.open(id, Place { channel, thread: None });
            }
            Update::Refused(reason) => self.say(reason),
        }

        self.draw();
    }

    fn event(&mut self, id: &str, event: Event) {
        let muted = self.muted(id);
        let (reading, entry) = (self.reading(id), self.entry_of(id));
        let (Some(server), Some(entry)) = (self.servers.get_mut(id), entry) else {
            return;
        };

        server.apply(event.clone());

        match event {
            Event::Posted(message) => {
                // a thread's replies are seen in the thread; the rest of its channel is not
                let seen = reading
                    == Some(Place { channel: message.channel, thread: message.parent });
                let notice = self.inbox.arrived(&entry, server, &muted, &message, seen).cloned();

                if let Some(notice) = notice
                    && !self.focused
                    && self.store.registry().settings.notifications
                {
                    crate::notify(
                        &match &notice.channel {
                            Some(channel) => format!("{} in #{channel}", notice.author),
                            None => notice.author.clone(),
                        },
                        &notice.text,
                        &entry.name,
                    );
                }

                if seen && message.author != Author::User(server.now.me) {
                    self.command(id, Command::Read(message.channel));
                }
            }
            Event::Deleted { message, .. } => self.inbox.gone(id, message),
            Event::Unread { channel, count: 0 } => self.inbox.read(id, Some(channel)),
            Event::ChannelGone(channel) => {
                if self.entry.as_deref() == Some(id)
                    && self.place.is_some_and(|place| place.channel == channel)
                {
                    self.place = None;
                    self.view = View::Welcome;
                    self.front = false;
                }

                self.left.retain(|entry, place| entry != id || place.channel != channel);
            }
            Event::ServerChanged => self.learn(id),
            _ => {}
        }
    }

    /// Takes the server's name and logo from its public page.
    fn learn(&self, id: &str) {
        let Some(entry) = self.entry_of(id) else {
            return;
        };
        let id = id.to_string();

        RUNTIME.spawn(async move {
            if let Ok(info) = probe::fetch_info(&entry.origin).await
                && (info.name != entry.name || info.icon_url != entry.icon_url)
            {
                post(move |app| {
                    app.edit(|registry| {
                        if let Some(entry) = registry.server_mut(&id) {
                            entry.name = info.name;
                            entry.icon_url = info.icon_url;
                        }

                        Ok(())
                    });
                });
            }
        });
    }

    /// A picture from `entry`'s server, once it is here.
    pub fn picture(&self, origin: &str, url: &str, side: u32) -> Option<slint::Image> {
        self.pictures.get(url, || {
            let (origin, url) = (origin.to_string(), url.to_string());

            RUNTIME.spawn(async move {
                let pixels: Option<Pixels> = crate::pictures::fetch(&origin, &url, side).await;

                post(move |app| {
                    app.pictures.arrived(&url, pixels);
                    app.draw();
                });
            });
        })
    }

    // --- going places -----------------------------------------------------------------------------

    /// The conversation the user is looking at, if it is on `id`.
    pub fn reading(&self, id: &str) -> Option<Place> {
        let seen = self.focused
            && self.view == View::Chat
            && (self.front || !self.narrow())
            && self.entry.as_deref() == Some(id);

        self.place.filter(|_| seen)
    }

    fn mark_open_read(&mut self) {
        let Some(id) = self.entry.clone() else {
            return;
        };

        if let Some(place) = self.reading(&id) {
            self.mark_read(&id, place.channel);
        }
    }

    fn mark_read(&mut self, id: &str, channel: i64) {
        self.inbox.read(id, Some(channel));

        if let Some(server) = self.servers.get_mut(id)
            && server.unread(channel) > 0
        {
            server.now.unread.insert(channel, 0);
            self.command(id, Command::Read(channel));
        }
    }

    fn keep_draft(&mut self) {
        let Some((entry, place)) = self.entry.clone().zip(self.place) else {
            return;
        };
        let draft = match std::mem::take(&mut self.mode) {
            Mode::Edit { kept, .. } => kept,
            _ => self.ui().get_draft().into(),
        };

        if draft.is_empty() {
            self.drafts.remove(&(entry, place));
        } else {
            self.drafts.insert((entry, place), draft);
        }
    }

    /// Puts text that could not be sent back where it was written.
    fn give_back(&mut self, id: &str, place: Place, text: String) {
        let here = self.entry.as_deref() == Some(id) && self.place == Some(place);

        if here && self.mode == Mode::New && self.ui().get_draft().is_empty() {
            self.ui().set_draft(text.into());
        } else {
            let draft = self.drafts.entry((id.to_string(), place)).or_default();

            *draft = if draft.is_empty() { text } else { format!("{text}\n{draft}") };
        }
    }

    fn open(&mut self, id: &str, place: Place) {
        if !self.servers.contains_key(id) {
            return;
        }

        if self.entry.as_deref() != Some(id) || self.place != Some(place) {
            self.keep_draft();
            self.mode = Mode::New;
            self.entry = Some(id.to_string());
            self.place = Some(place);

            let draft = self.drafts.remove(&(id.to_string(), place)).unwrap_or_default();

            self.ui().set_draft(draft.into());
            self.to_end();
        }

        self.left.insert(id.to_string(), place);
        self.sidebar_dms = self.servers.get(id).is_some_and(|it| it.is_dm(place.channel));
        self.view = View::Chat;
        self.front = true;
        self.to_box();
        self.refresh();
        self.mark_open_read();
        self.draw();
    }

    fn to_end(&self) {
        self.ui().set_to_end(self.ui().get_to_end().wrapping_add(1));
    }

    fn to_box(&self) {
        self.ui().set_to_box(self.ui().get_to_box().wrapping_add(1));
    }

    /// Asks for the newest page of the open conversation, if what is held may be stale.
    fn refresh(&mut self) {
        let Some((id, place)) = self.entry.clone().zip(self.place) else {
            return;
        };
        let Some(server) = self.servers.get_mut(&id) else {
            return;
        };
        let online = server.status == Status::Online || !server.now.users.is_empty();
        let timeline = server.timelines.entry(place).or_default();

        if online && !timeline.current && !timeline.loading {
            timeline.loading = true;
            timeline.error = None;
            self.command(&id, Command::History { place, before: None });
        }

        self.draw();
    }

    fn older(&mut self) {
        let Some((id, place)) = self.entry.clone().zip(self.place) else {
            return;
        };
        let timeline =
            self.servers.get_mut(&id).and_then(|server| server.timelines.get_mut(&place));

        if let Some(timeline) = timeline
            && !timeline.loading
            && let Some(before) = timeline.older.clone()
        {
            timeline.loading = true;
            self.command(&id, Command::History { place, before: Some(before) });
            self.draw();
        }
    }

    fn first_channel(&mut self) {
        // a phone shows the list instead, and the user picks
        if self.narrow() {
            return;
        }

        let Some(id) = self.entry.clone() else {
            return;
        };
        let first = self.servers.get(&id).and_then(|server| {
            server
                .sections()
                .into_iter()
                .flat_map(|(_, channels)| channels)
                .find(|channel| !channel.voice)
                .map(|channel| channel.id)
        });

        if let Some(channel) = first {
            self.open(&id, Place { channel, thread: None });
        }
    }

    fn select(&mut self, id: &str) {
        self.close_sheet();

        if let Some(place) = self.left.get(id).copied() {
            self.open(id, place);
        } else {
            self.keep_draft();
            self.entry = Some(id.to_string());
            self.place = None;
            self.sidebar_dms = false;
            self.view = View::Welcome;
            self.first_channel();
        }

        // on a phone a server is its list of channels
        if self.narrow() {
            self.front = false;
        }

        self.draw();
    }

    fn tile(&mut self, id: &str) {
        let open = {
            let registry = self.store.registry();

            registry.folders.iter().find(|folder| folder.id == id).map(|folder| folder.expanded)
        };

        match open {
            Some(open) => {
                self.edit(|registry| registry.rail().set_folder_expanded(id, !open));
            }
            None => self.select(id),
        }
    }

    fn channel(&mut self, channel: i64) {
        let Some(id) = self.entry.clone() else {
            return;
        };
        let voice = self.servers.get(&id).is_some_and(|server| {
            !server.is_dm(channel) && server.now.channels.get(&channel).is_some_and(|it| it.voice)
        });

        if voice {
            self.keep_draft();
            self.place = Some(Place { channel, thread: None });
            self.ui().set_draft(SharedString::new());
            self.view = View::Voice;
            self.front = true;
            self.draw();
        } else {
            self.open(&id, Place { channel, thread: None });
        }
    }

    fn section(&mut self, category: i64) {
        if let Some(id) = self.entry.clone() {
            let key = (id, category);

            if !self.shut.remove(&key) {
                self.shut.insert(key);
            }

            self.draw();
        }
    }

    /// Starts, or goes back to, a conversation with someone from the member list.
    fn member(&mut self, user: i64) {
        let Some(id) = self.entry.clone() else {
            return;
        };

        if self.servers.get(&id).is_some_and(|server| server.now.me != user) {
            self.command(&id, Command::OpenDm(user));
        }
    }

    fn thread(&mut self, message: i64) {
        if let Some((id, place)) = self.entry.clone().zip(self.place) {
            self.open(&id, Place { channel: place.channel, thread: Some(message) });
        }
    }

    fn back(&mut self) {
        match self.entry.clone().zip(self.place) {
            Some((id, Place { channel, thread: Some(_) })) => {
                self.open(&id, Place { channel, thread: None });
            }
            _ => self.front = false,
        }

        self.draw();
    }

    fn show(&mut self, view: View) {
        self.close_sheet();
        self.view = view;
        self.front = false;
        self.draw();
    }

    /// Follows a row of the inbox, the conversations or the switcher.
    fn go(&mut self, key: &str) {
        self.close_sheet();

        match Target::from_key(key) {
            Some(Target::Server(id)) => self.select(&id),
            Some(Target::Place(id, place)) => self.open(&id, place),
            Some(Target::Person(id, user)) => self.command(&id, Command::OpenDm(user)),
            None => {}
        }
    }

    // --- writing ----------------------------------------------------------------------------------

    fn typed(&mut self) {
        let Some((id, place)) = self.entry.clone().zip(self.place) else {
            return;
        };
        let due = self.typed.is_none_or(|at| at.elapsed() >= TYPING_EVERY);

        if due && !self.ui().get_draft().is_empty() && !matches!(self.mode, Mode::Edit { .. }) {
            self.typed = Some(Instant::now());
            self.command(&id, Command::Typing(place));
        }
    }

    fn send(&mut self) {
        // whatever has the focus, nothing is said from behind a sheet
        if self.ui().get_sheet() != Sheet::None {
            return;
        }

        let Some((id, place)) = self.entry.clone().zip(self.place) else {
            return;
        };
        let draft: String = self.ui().get_draft().into();

        if draft.trim().is_empty() {
            return;
        }

        let Some(server) = self.servers.get(&id) else {
            return;
        };
        let people: Vec<(i64, &str)> =
            server.now.users.values().map(|user| (user.id, user.name.as_str())).collect();
        let html = compose(&draft, &people);

        if html.chars().count() > MAX_MESSAGE {
            self.say("That message is too long for Sharkord");

            return;
        }

        if !self.links.get(&id).is_some_and(|link| !link.is_closed()) {
            self.say("You are signed out of this server");

            return;
        }

        let next = match std::mem::take(&mut self.mode) {
            Mode::New => {
                self.command(&id, Command::Send { place, html, reply_to: None, draft });
                String::new()
            }
            Mode::Reply { message, .. } => {
                self.command(&id, Command::Send { place, html, reply_to: Some(message), draft });
                String::new()
            }
            Mode::Edit { message, kept } => {
                self.command(&id, Command::Edit { message, html });
                kept
            }
        };

        self.typed = None;
        self.ui().set_draft(next.into());
        self.to_end();
        self.draw();
    }

    fn cancel_mode(&mut self) {
        if let Mode::Edit { kept, .. } = std::mem::take(&mut self.mode) {
            self.ui().set_draft(kept.into());
        }

        self.draw();
    }

    fn react(&mut self, message: i64, code: &str) {
        if let Some(id) = self.entry.clone() {
            self.command(&id, Command::React { message, emoji: code.to_string() });
        }
    }

    // --- sheets -----------------------------------------------------------------------------------

    fn sheet(&mut self, sheet: Sheet, about: About) {
        let ui = self.ui();

        ui.set_busy(false);
        ui.set_sheet_error(SharedString::new());
        ui.set_sheet_value(SharedString::new());
        // taken down first, so one of the same kind starts afresh
        ui.set_sheet(sheet);
        self.about = about;
        self.sheets += 1;
    }

    fn close_sheet(&mut self) {
        self.sheet(Sheet::None, About::Nothing);

        if self.view == View::Chat {
            self.to_box();
        }
    }

    fn menu(&mut self, title: &str, faces: &[(String, bool)], choices: Vec<ui::Choice>, about: About) {
        self.screen.menu(faces, choices);
        self.ui().set_sheet_title(title.into());

        let (x, y) = CURSOR.get();

        self.ui().set_menu_x(x);
        self.ui().set_menu_y(y);
        self.sheet(Sheet::Menu, about);
    }

    fn prompt(&mut self, title: &str, hint: &str, value: &str, about: About) {
        self.sheet(Sheet::Prompt, about);

        let ui = self.ui();

        ui.set_sheet_title(title.into());
        ui.set_sheet_text(hint.into());
        ui.set_sheet_value(value.into());
    }

    fn switcher(&mut self) {
        self.sheet(Sheet::Switcher, About::Nothing);
        self.search("");
    }

    fn search(&mut self, text: &str) {
        let found = find(&self.store.registry(), &self.servers, text, 8);
        let leads = found.iter().map(|found| self.found(found)).collect();

        self.screen.found(leads);
    }

    fn tile_menu(&mut self, id: &str) {
        let id = match id {
            "" => self.entry.clone().unwrap_or_default(),
            id => id.to_string(),
        };
        let folder = self.store.registry().folders.iter().find(|it| it.id == id).cloned();

        if let Some(folder) = folder {
            let choices = vec![
                choice("rename", "Rename"),
                choice("ungroup", "Take the folder apart"),
            ];

            self.menu(&folder.name, &[], choices, About::Folder(id));

            return;
        }

        let Some(entry) = self.entry_of(&id) else {
            return;
        };
        let signed_out = matches!(
            self.servers.get(&id).map(|server| &server.status),
            Some(Status::SignedOut(_)) | None
        );
        let level = |level: NotifyLevel, id: &str, label: &str| ui::Choice {
            on: entry.notify == level,
            ..choice(id, label)
        };
        let mut choices = vec![
            choice("read", "Mark all as read"),
            level(NotifyLevel::All, "notify:all", "Inbox: every message"),
            level(NotifyLevel::Mentions, "notify:mentions", "Inbox: mentions and direct messages"),
            level(NotifyLevel::Dms, "notify:dms", "Inbox: direct messages only"),
            choice("up", "Move up"),
            choice("down", "Move down"),
        ];

        if entry.folder_id.is_some() {
            choices.push(choice("unfold", "Take out of the folder"));
        } else if self.store.registry().servers.len() > 1 {
            choices.push(choice("folders", "Put in a folder…"));
        }

        choices.push(choice("browse", "Open in the browser"));

        if signed_out {
            choices.push(choice("sign-in", "Sign in"));
        } else {
            choices.push(choice("forget", "Forget the kept password"));
            choices.push(choice("sign-out", "Sign out"));
        }

        choices.push(danger("remove", "Remove from Shiver"));
        self.menu(&entry.name, &[], choices, About::Server(id));
    }

    fn channel_menu(&mut self, channel: i64) {
        let Some(id) = self.entry.clone() else {
            return;
        };
        let Some(server) = self.servers.get(&id) else {
            return;
        };
        let title = server.title(channel);
        let muted = self.muted(&id).contains(&channel);

        self.menu(
            &title,
            &[],
            vec![
                choice("read", "Mark as read"),
                choice("mute", if muted { "Unmute" } else { "Mute" }),
            ],
            About::Channel(id, channel),
        );
    }

    fn message_menu(&mut self, message: i64) {
        let Some((id, place)) = self.entry.clone().zip(self.place) else {
            return;
        };
        let Some(server) = self.servers.get(&id) else {
            return;
        };
        let Some(found) = server
            .timelines
            .get(&place)
            .and_then(|timeline| timeline.messages.iter().find(|it| it.id == message))
        else {
            return;
        };
        let me = server.now.me;
        let mine = found.author == Author::User(me);
        let faces: Vec<(String, bool)> = FACES
            .iter()
            .map(|code| {
                let on = found
                    .reactions
                    .iter()
                    .any(|(known, who)| known == code && who.contains(&me));

                ((*code).to_string(), on)
            })
            .collect();
        let name = server.author(&found.author);
        let mut choices = vec![choice("react", "React with another emoji…"), choice("reply", "Reply")];

        if place.thread.is_none() {
            choices.push(choice(
                "thread",
                if found.replies > 0 { "Open the thread" } else { "Start a thread" },
            ));
        }

        choices.push(choice("copy", "Copy text"));
        choices.extend(found.body.links().into_iter().take(5).map(|link| {
            choice(&format!("link:{link}"), &format!("Open {}", without_scheme(link)))
        }));

        if !mine && matches!(found.author, Author::User(_)) && !server.is_dm(place.channel) {
            choices.push(choice("dm", &format!("Message {name}")));
        }

        if mine && found.editable {
            choices.push(choice("edit", "Edit"));
        }

        if mine {
            choices.push(danger("delete", "Delete"));
        }

        self.menu(&name, &faces, choices, About::Message(id, place, message));
    }

    fn choose(&mut self, chosen: &str) {
        let about = self.about.clone();

        self.close_sheet();

        match about {
            About::Server(id) => self.choose_for_server(&id, chosen),
            About::Folders(id) => match chosen.split_once(':') {
                Some(("into", folder)) => {
                    let folder = folder.to_string();

                    self.edit(|registry| registry.rail().set_server_folder(&id, Some(folder)));
                }
                Some(("with", other)) => {
                    self.prompt("Name the folder", "Games, work…", "", About::NewFolder(id, other.into()));
                }
                _ => {}
            },
            About::Folder(id) => match chosen {
                "rename" => {
                    let name = {
                        let registry = self.store.registry();

                        registry.folders.iter().find(|it| it.id == id).map(|it| it.name.clone())
                    };

                    self.prompt(
                        "Rename the folder",
                        "",
                        &name.unwrap_or_default(),
                        About::RenameFolder(id),
                    );
                }
                "ungroup" => {
                    self.edit(|registry| registry.rail().delete_folder(&id));
                }
                _ => {}
            },
            About::Channel(id, channel) => match chosen {
                "read" => {
                    self.mark_read(&id, channel);
                    self.draw();
                }
                "mute" => self.toggle_mute(&id, channel),
                _ => {}
            },
            About::Message(id, place, message) => {
                self.choose_for_message(&id, place, message, chosen);
            }
            About::Remove(id) if chosen == "remove" => self.remove(&id),
            About::Delete(id, message) if chosen == "delete" => {
                self.command(&id, Command::Delete(message));
            }
            _ => {}
        }
    }

    fn choose_for_server(&mut self, id: &str, chosen: &str) {
        match chosen {
            "read" => {
                let unread: Vec<i64> = self
                    .servers
                    .get(id)
                    .map(|server| {
                        server
                            .now
                            .unread
                            .iter()
                            .filter(|(_, count)| **count > 0)
                            .map(|(channel, _)| *channel)
                            .collect()
                    })
                    .unwrap_or_default();

                for channel in unread {
                    self.mark_read(id, channel);
                }

                self.inbox.read(id, None);
                self.draw();
            }
            "notify:all" | "notify:mentions" | "notify:dms" => {
                let level = match chosen {
                    "notify:mentions" => NotifyLevel::Mentions,
                    "notify:dms" => NotifyLevel::Dms,
                    _ => NotifyLevel::All,
                };

                self.edit(|registry| {
                    if let Some(entry) = registry.server_mut(id) {
                        entry.notify = level;
                    }

                    Ok(())
                });
            }
            "up" | "down" => {
                self.edit(|registry| {
                    registry.nudge(id, chosen == "down");

                    Ok(())
                });
            }
            "unfold" => {
                self.edit(|registry| registry.rail().set_server_folder(id, None));
            }
            "folders" => {
                let choices: Vec<ui::Choice> = {
                    let registry = self.store.registry();
                    let folders = registry.folders.iter().map(|folder| {
                        choice(&format!("into:{}", folder.id), &format!("Into {}", folder.name))
                    });
                    let others = registry
                        .servers
                        .iter()
                        .filter(|server| server.id != id && server.folder_id.is_none())
                        .map(|server| {
                            choice(
                                &format!("with:{}", server.id),
                                &format!("New folder with {}", server.name),
                            )
                        });

                    folders.chain(others).collect()
                };

                self.menu("Put in a folder", &[], choices, About::Folders(id.to_string()));
            }
            "browse" => self.browse_server(id),
            "sign-in" => self.ask_password(id),
            "forget" => {
                let id = id.to_string();

                RUNTIME.spawn(async move {
                    let done = secrets::forget(Secret::Password, &id).await;

                    post(move |app| match done {
                        Ok(()) => app.say("Forgotten. You will be asked when the session ends."),
                        Err(error) => app.say(format!("The password is still kept: {error}")),
                    });
                });
            }
            "sign-out" => self.sign_out(id),
            "remove" => {
                let name = self.entry_of(id).map(|entry| entry.name).unwrap_or_default();

                self.menu(
                    &format!("Remove {name} from Shiver? Your account there stays."),
                    &[],
                    vec![danger("remove", "Remove"), choice("cancel", "Cancel")],
                    About::Remove(id.to_string()),
                );
            }
            _ => {}
        }
    }

    fn choose_for_message(&mut self, id: &str, place: Place, message: i64, chosen: &str) {
        let Some(server) = self.servers.get(id) else {
            return;
        };
        // it may have been deleted while the menu was up
        let Some(found) = server
            .timelines
            .get(&place)
            .and_then(|timeline| timeline.messages.iter().find(|it| it.id == message))
            .cloned()
        else {
            return;
        };
        let name = server.author(&found.author);

        match chosen {
            "react" => self.prompt(
                "React with",
                "An emoji, or its name: shark",
                "",
                About::Emoji(id.to_string(), message),
            ),
            "reply" => {
                self.cancel_mode();
                self.mode = Mode::Reply { message, name };
                self.to_box();
                self.draw();
            }
            "thread" => self.thread(message),
            "copy" => self.copy(&found.body.source()),
            "dm" => {
                if let Author::User(user) = found.author {
                    self.command(id, Command::OpenDm(user));
                }
            }
            "edit" => {
                self.cancel_mode();

                let kept = self.ui().get_draft().into();

                self.mode = Mode::Edit { message, kept };
                self.ui().set_draft(found.body.source().into());
                self.to_box();
                self.draw();
            }
            "delete" => self.menu(
                "Delete this message for everyone?",
                &[],
                vec![danger("delete", "Delete"), choice("cancel", "Cancel")],
                About::Delete(id.to_string(), message),
            ),
            chosen => {
                if let Some(code) = chosen.strip_prefix("react:") {
                    self.react(message, code);
                } else if let Some(link) = chosen.strip_prefix("link:") {
                    self.link(link);
                }
            }
        }
    }

    fn prompted(&mut self, value: &str) {
        let value = value.trim();

        if value.is_empty() {
            return;
        }

        let about = self.about.clone();

        self.close_sheet();

        match about {
            About::NewFolder(id, other) => {
                let folder = uuid::Uuid::new_v4().to_string();

                self.edit(|registry| {
                    registry.rail().create_folder(folder, value, &[id, other]).map(drop)
                });
            }
            About::RenameFolder(id) => {
                self.edit(|registry| registry.rail().rename_folder(&id, value));
            }
            About::Emoji(id, message) => {
                let name = value.trim_matches(':').to_lowercase();
                let code = emojis::get(value)
                    .or_else(|| emojis::get_by_shortcode(&name))
                    .and_then(|emoji| emoji.shortcode());

                match code {
                    Some(code) => {
                        let emoji = code.to_string();

                        self.command(&id, Command::React { message, emoji });
                    }
                    None => self.say("That is not an emoji Shiver knows"),
                }
            }
            _ => {}
        }
    }

    fn toggle_mute(&mut self, id: &str, channel: i64) {
        let mut mutes = self.muted(id);

        if !mutes.remove(&channel) {
            mutes.insert(channel);
        }

        let kept = mutes.clone();
        let saved = self.edit(|registry| {
            registry.set_muted_for(id, kept);

            Ok(())
        });

        // the companion plugin carries them to the user's other devices
        if saved && self.servers.get(id).is_some_and(|server| server.now.plugin) {
            self.command(id, Command::Mutes(mutes));
        }
    }

    // --- links ------------------------------------------------------------------------------------

    fn link(&mut self, url: &str) {
        let Some(entry) = self.entry.as_deref().and_then(|id| self.entry_of(id)) else {
            return;
        };
        let Ok(url) = Url::parse(url) else {
            return;
        };
        let decision =
            links::decide(&self.store.registry().trusted, &entry.id, &entry.name, &url);

        match decision {
            Decision::Refuse => self.say("Shiver does not open links like that one"),
            Decision::Open => self.browse(&url),
            Decision::Ask { site, question, .. } => {
                self.ui().set_sheet_site(site.clone().into());
                self.ui().set_sheet_text(question.into());
                self.sheet(Sheet::Link, About::Link { entry: entry.id, url, site });
            }
        }
    }

    fn link_answer(&mut self, open: bool, always: bool) {
        let About::Link { entry, url, site } = self.about.clone() else {
            return;
        };

        self.close_sheet();

        if always {
            self.edit(|registry| {
                links::trust(&mut registry.trusted, &entry, site);

                Ok(())
            });
        }

        if open {
            self.browse(&url);
        }
    }

    /// A file on the server it was posted to, which the user already chose to be on.
    fn attachment(&mut self, url: &str) {
        let Some(entry) = self.entry.as_deref().and_then(|id| self.entry_of(id)) else {
            return;
        };

        match Url::parse(url) {
            Ok(url) if is_same_origin(&entry.origin, &url) => self.browse(&url),
            _ => self.link(url),
        }
    }

    fn browse_server(&mut self, id: &str) {
        if let Some(url) = self.entry_of(id).and_then(|entry| Url::parse(&entry.origin).ok()) {
            self.browse(&url);
        }
    }

    fn browse(&self, url: &Url) {
        let url = url.to_string();

        // some systems wait for the browser to start
        RUNTIME.spawn_blocking(move || {
            if let Err(error) = webbrowser::open(&url) {
                log::warn!("no browser would open: {error}");
                post(|app| app.say("No browser could be opened"));
            }
        });
    }

    fn copy(&mut self, text: &str) {
        self.window.invoke_copy(text.into());
        self.say("Copied");
    }

    fn colours(&mut self, ground: &str, accent: &str) {
        let parse = |value: &str| {
            let value = format!("#{}", value.trim().trim_start_matches('#'));

            shiver_core::model::sanitised_optional_color(Some(&value))
        };

        match (parse(ground), parse(accent)) {
            (Some(theme_color), Some(accent_color)) => {
                self.edit(|registry| {
                    registry.settings.colors = shiver_core::model::Colors {
                        theme_color,
                        accent_color,
                        text_color: None,
                        accent_text_color: None,
                        sidebar_color: None,
                    };

                    Ok(())
                });
            }
            _ => self.say("A colour is written #rrggbb"),
        }
    }

    // --- accounts ---------------------------------------------------------------------------------

    fn add(&mut self) {
        self.sheet(Sheet::Add, About::Nothing);
    }

    fn sheet_error(&self, error: impl Display) {
        self.ui().set_busy(false);
        self.ui().set_sheet_error(error.to_string().into());
    }

    fn check_and_add(&mut self, address: &str, identity: &str, password: &str, keep: bool) {
        let identity = identity.trim().to_string();
        let origin = match normalize_origin(address) {
            Ok(origin) => origin,
            Err(error) => return self.sheet_error(error),
        };

        if identity.is_empty() || password.is_empty() {
            return self.sheet_error("Enter your username and password");
        }

        let known = self.store.registry().servers.iter().any(|entry| {
            entry.origin == origin && entry.identity.as_deref() == Some(identity.as_str())
        });

        if known {
            return self.sheet_error("That account is already in Shiver");
        }

        let id = uuid::Uuid::new_v4().to_string();
        let password = Zeroizing::new(password.to_string());
        let sheet = self.sheets;

        self.ui().set_busy(true);
        self.ui().set_sheet_error(SharedString::new());
        RUNTIME.spawn(async move {
            let made = async {
                let info = probe::fetch_info(&origin).await?;
                let signed_in = login::sign_in(&origin, &identity, &password).await?;

                Ok::<_, Error>((info, signed_in))
            };

            match made.await {
                Err(error) => post(move |app| {
                    if app.sheets == sheet {
                        app.sheet_error(error);
                    }
                }),
                Ok((info, signed_in)) => {
                    let session = Zeroizing::new(signed_in.token);
                    let kept = keep_secrets(&id, &session, keep.then_some(password)).await;
                    let code = signed_in.recovery_code;

                    post(move |app| app.added(id, info, identity, session, code, kept));
                }
            }
        });
    }

    fn added(
        &mut self,
        id: String,
        info: ServerInfo,
        identity: String,
        session: SecretString,
        code: Option<String>,
        kept: Result<(), String>,
    ) {
        let name = info.name.clone();
        let saved = self.edit(|registry| {
            let entry = Entry {
                id: id.clone(),
                origin: info.origin,
                name: info.name,
                icon_url: info.icon_url,
                identity: Some(identity),
                folder_id: None,
                position: registry.next_position(),
                notify: NotifyLevel::default(),
                signed_out: false,
            };

            registry.servers.push(entry);

            Ok(())
        });

        if !saved {
            forget_secrets(id);
            self.ui().set_busy(false);
        } else {
            self.connect(&id, Some(session));
            self.select(&id);
        }

        if let Err(error) = kept {
            self.say(format!("You will have to sign in again next time: {error}"));
        }

        // even if the entry could not be saved: the account was made, and this is shown once
        if let Some(code) = code {
            self.sheet(Sheet::Code, About::Nothing);
            self.ui().set_sheet_title(name.into());
            self.ui().set_sheet_value(code.into());
        }
    }

    fn ask_password(&mut self, id: &str) {
        let Some(entry) = self.entry_of(id) else {
            return;
        };

        self.ui().set_sheet_title(format!("Sign in to {}", entry.name).into());
        self.ui().set_sheet_text(
            format!("As {}, at {}", entry.identity.unwrap_or_default(), entry.origin).into(),
        );
        self.sheet(Sheet::SignIn, About::SignIn(id.to_string()));
    }

    fn sign_in(&mut self, password: &str, keep: bool) {
        let About::SignIn(id) = self.about.clone() else {
            return;
        };
        let Some(Entry { origin, identity: Some(identity), .. }) = self.entry_of(&id) else {
            return;
        };
        let password = Zeroizing::new(password.to_string());
        let sheet = self.sheets;

        self.ui().set_busy(true);
        self.ui().set_sheet_error(SharedString::new());
        RUNTIME.spawn(async move {
            match login::sign_in(&origin, &identity, &password).await {
                Err(error) => post(move |app| {
                    if app.sheets == sheet {
                        app.sheet_error(error);
                    }
                }),
                Ok(signed_in) => {
                    let session = Zeroizing::new(signed_in.token);
                    let kept = keep_secrets(&id, &session, keep.then_some(password)).await;

                    post(move |app| {
                        // removed meanwhile: nothing is left to hold these
                        if app.entry_of(&id).is_none() {
                            forget_secrets(id);

                            return;
                        }

                        app.edit(|registry| {
                            if let Some(entry) = registry.server_mut(&id) {
                                entry.signed_out = false;
                            }

                            Ok(())
                        });
                        app.connect(&id, Some(session));

                        if app.sheets == sheet {
                            app.close_sheet();
                        }

                        if let Err(error) = kept {
                            app.say(format!("You will have to sign in again next time: {error}"));
                        }
                    });
                }
            }
        });
    }

    fn sign_out(&mut self, id: &str) {
        let saved = self.edit(|registry| {
            if let Some(entry) = registry.server_mut(id) {
                entry.signed_out = true;
            }

            Ok(())
        });

        if saved {
            self.disconnect(id);

            if let Some(server) = self.servers.get_mut(id) {
                *server = Server::default();
                server.status = Status::SignedOut("Signed out".into());
            }

            self.leave(id);
            forget_secrets(id.to_string());
        }
    }

    /// Forgets where the user was on a server that has nothing to show any more.
    fn leave(&mut self, id: &str) {
        self.left.remove(id);
        self.drafts.retain(|(entry, _), _| entry != id);
        self.inbox.forget(id);

        if self.entry.as_deref() == Some(id) {
            self.place = None;
            self.mode = Mode::New;
            self.ui().set_draft(SharedString::new());
            self.view = View::Welcome;
            self.front = false;
        }

        self.draw();
    }

    fn remove(&mut self, id: &str) {
        let saved = self.edit(|registry| {
            registry.servers.retain(|entry| entry.id != id);
            registry.set_muted_for(id, []);
            links::forget_entry(&mut registry.trusted, id);
            registry.rail().prune_folders();

            Ok(())
        });

        if !saved {
            return;
        }

        self.disconnect(id);
        self.servers.remove(id);
        self.leave(id);
        forget_secrets(id.to_string());

        if self.entry.as_deref() == Some(id) {
            let next = self.store.registry().ordered().first().map(|entry| entry.id.clone());

            self.entry = None;

            if let Some(next) = next {
                self.select(&next);
            }
        }
    }
}

fn without_scheme(link: &str) -> &str {
    link.trim_start_matches("https://")
}

fn choice(id: &str, label: &str) -> ui::Choice {
    ui::Choice { id: id.into(), label: label.into(), danger: false, on: false }
}

fn danger(id: &str, label: &str) -> ui::Choice {
    ui::Choice { danger: true, ..choice(id, label) }
}

/// Keeps a session and, if the user agreed, the password it came from. One kept before and not
/// agreed to now is forgotten.
async fn keep_secrets(
    id: &str,
    session: &SecretString,
    password: Option<SecretString>,
) -> Result<(), String> {
    secrets::store(Secret::Session, id, session.clone()).await?;

    match password {
        Some(password) => secrets::store(Secret::Password, id, password).await,
        None => secrets::forget(Secret::Password, id).await,
    }
}

fn forget_secrets(id: String) {
    RUNTIME.spawn(async move {
        for kind in [Secret::Session, Secret::Password] {
            if let Err(error) = secrets::forget(kind, &id).await {
                log::warn!("a secret of {id} could not be deleted: {error}");
                post(|app| {
                    app.say("Your system's keychain would not delete this account's sign-in");
                });
            }
        }
    });
}

/// The user came back to the app or left it, where the system says so (Android).
#[cfg(target_os = "android")]
pub fn focused(focused: bool) {
    with(|app| app.focus(focused));
}
