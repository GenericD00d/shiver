//! Drawing: the app's state as rows for the interface. Only rows that differ are touched, so the
//! list keeps its place and a busy server costs little.

use std::{collections::HashSet, rc::Rc};

use chrono::{DateTime, Datelike, Local, TimeZone};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, SharedString, StyledText, VecModel};

use crate::{
    app::{App, Mode},
    look::{Look, hex, presets},
    net::{Place, Status},
    pictures::MAX_BYTES,
    proto::{Attachment, Author, Message},
    state::{Entry, Found, Server, Target, Tile},
    ui::{self, ChannelRow, Lead, RowKind, Theme, Ui, View},
};

/// How big pictures are decoded and drawn.
const FACE: u32 = 96;
const PICTURE: u32 = 840;
const PICTURE_SIDE: f32 = 420.0;
const PICTURE_TALL: f32 = 340.0;
const EMOJI: &str = if cfg!(target_os = "windows") {
    "Segoe UI Emoji"
} else if cfg!(target_vendor = "apple") {
    "Apple Color Emoji"
} else {
    "Noto Color Emoji"
};
/// Messages by one person this close together read as one.
const TOGETHER: u64 = 5 * 60 * 1000;

/// Rows on screen, and what each was made from.
struct List<K, T> {
    model: Rc<VecModel<T>>,
    made_from: Vec<K>,
}

impl<K: PartialEq, T: Clone + 'static> List<K, T> {
    fn new() -> Self {
        Self { model: Rc::new(VecModel::default()), made_from: Vec::new() }
    }

    fn shown(&self) -> ModelRc<T> {
        self.model.clone().into()
    }

    /// Makes the rows be `from`, leaving alone those that already are.
    fn sync(&mut self, from: Vec<K>, make: impl Fn(&K) -> T) {
        let (old, new) = (self.made_from.len(), from.len());
        let most = old.min(new);
        let head = (0..most).take_while(|at| self.made_from[*at] == from[*at]).count();
        let tail = (0..most - head)
            .take_while(|at| self.made_from[old - 1 - at] == from[new - 1 - at])
            .count();
        let (gone, come) = (old - head - tail, new - head - tail);

        for at in head..head + gone.min(come) {
            self.model.set_row_data(at, make(&from[at]));
        }

        for at in head + gone..head + come {
            self.model.insert(at, make(&from[at]));
        }

        for _ in come..gone {
            self.model.remove(head + come);
        }

        self.made_from = from;
    }
}

pub struct Screen {
    tiles: List<ui::Tile, ui::Tile>,
    channels: List<ChannelRow, ChannelRow>,
    members: List<ChannelRow, ChannelRow>,
    messages: List<Line, ui::MessageRow>,
    leads: List<Lead, Lead>,
    found: List<Lead, Lead>,
    choices: List<ui::Choice, ui::Choice>,
    faces: List<ui::Choice, ui::Choice>,
    looks: List<ui::Choice, ui::Choice>,
    look: Option<Look>,
}

/// A message as it is drawn.
#[derive(Debug, Clone, PartialEq)]
struct Line {
    message: Message,
    day: String,
    first: bool,
    author: String,
    face: Option<Image>,
    time: String,
    reply: String,
    to_me: bool,
    me: i64,
    online: bool,
    pictures: Vec<Option<Image>>,
    mention: String,
}

impl Screen {
    pub fn new(window: &ui::App) -> Self {
        let screen = Self {
            tiles: List::new(),
            channels: List::new(),
            members: List::new(),
            messages: List::new(),
            leads: List::new(),
            found: List::new(),
            choices: List::new(),
            faces: List::new(),
            looks: List::new(),
            look: None,
        };
        let ui = window.global::<Ui>();

        ui.set_tiles(screen.tiles.shown());
        ui.set_channels(screen.channels.shown());
        ui.set_members(screen.members.shown());
        ui.set_messages(screen.messages.shown());
        ui.set_leads(screen.leads.shown());
        ui.set_found(screen.found.shown());
        ui.set_choices(screen.choices.shown());
        ui.set_faces(screen.faces.shown());
        ui.set_looks(screen.looks.shown());
        ui.set_version(env!("CARGO_PKG_VERSION").into());
        window.global::<Theme>().set_emoji(EMOJI.into());
        window.global::<Theme>().set_touch(
            cfg!(target_os = "android")
                // to work on the phone's layout at a desk
                || cfg!(debug_assertions) && std::env::var_os("SHIVER_TOUCH").is_some(),
        );

        screen
    }

    pub fn menu(&mut self, faces: &[(String, bool)], choices: Vec<ui::Choice>) {
        let faces = faces
            .iter()
            .map(|(code, on)| ui::Choice {
                id: code.into(),
                label: face(code).into(),
                danger: false,
                on: *on,
            })
            .collect();

        self.faces.sync(faces, Clone::clone);
        self.choices.sync(choices, Clone::clone);
    }

    pub fn found(&mut self, leads: Vec<Lead>) {
        self.found.sync(leads, Clone::clone);
    }
}

// --- words ----------------------------------------------------------------------------------------

/// The emoji a shortcode stands for. A server's own emoji stay as their names.
fn face(code: &str) -> String {
    emojis::get_by_shortcode(code).map_or_else(|| format!(":{code}:"), |emoji| emoji.to_string())
}

fn initials(name: &str) -> String {
    name.split(|character: char| !character.is_alphanumeric())
        .filter_map(|word| word.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

fn local(at: u64) -> DateTime<Local> {
    Local
        .timestamp_millis_opt(i64::try_from(at).unwrap_or(0))
        .single()
        .unwrap_or_else(Local::now)
}

fn clock(at: u64) -> String {
    local(at).format("%H:%M").to_string()
}

/// How long ago, in Sharkord's words.
fn ago(at: u64, now: DateTime<Local>) -> String {
    let minutes = (now - local(at)).num_seconds().max(0) / 60;
    let hours = (minutes + 30) / 60;
    let days = (minutes + 720) / 1440;
    let some = |count: i64, unit: &str| {
        format!("{count} {unit}{} ago", if count == 1 { "" } else { "s" })
    };

    match minutes {
        0 => "less than a minute ago".into(),
        1..45 => some(minutes, "minute"),
        45..1440 => format!("about {}", some(hours.max(1), "hour")),
        1440..43_200 => some(days.max(1), "day"),
        _ => local(at).format("%-d %B %Y").to_string(),
    }
}

fn day(at: u64, now: DateTime<Local>) -> String {
    let date = local(at).date_naive();
    let today = now.date_naive();

    if date == today {
        "Today".into()
    } else if Some(date) == today.pred_opt() {
        "Yesterday".into()
    } else if date.year() == today.year() {
        date.format("%A %-d %B").to_string()
    } else {
        date.format("%-d %B %Y").to_string()
    }
}

fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.0} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// "Ana is typing", "Ana and Ben are typing", "Several people are typing".
fn typing(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("{one} is typing…"),
        [one, other] => format!("{one} and {other} are typing…"),
        _ => "Several people are typing…".into(),
    }
}

// --- rows -----------------------------------------------------------------------------------------

fn message_row(line: &Line) -> ui::MessageRow {
    let Message { id, body, edited, reply, replies, files, reactions, .. } = &line.message;
    let text = body.markdown(&line.mention);
    let links = body.links();
    let files: Vec<ui::FileRow> = files
        .iter()
        .zip(&line.pictures)
        .map(|(file, picture)| {
            let natural = picture.as_ref().map(|picture| picture.size()).unwrap_or_default();
            let (wide, high) = (natural.width as f32, natural.height as f32);
            let scale = (PICTURE_SIDE / wide.max(1.0)).min(PICTURE_TALL / high.max(1.0)).min(1.0);

            ui::FileRow {
                name: (&file.name).into(),
                detail: size(file.size).into(),
                url: (&file.url).into(),
                image: file.image,
                ready: picture.is_some(),
                picture: picture.clone().unwrap_or_default(),
                wide: (wide * scale).max(24.0),
                high: (high * scale).max(24.0),
            }
        })
        .collect();
    let reactions: Vec<ui::Reaction> = reactions
        .iter()
        .map(|(code, who)| ui::Reaction {
            code: code.into(),
            face: face(code).into(),
            count: who.len() as i32,
            mine: who.contains(&line.me),
        })
        .collect();

    ui::MessageRow {
        id: *id as i32,
        day: (&line.day).into(),
        first: line.first,
        online: line.online,
        mine: line.message.author == Author::User(line.me),
        editable: line.message.editable,
        author: (&line.author).into(),
        initials: initials(&line.author).into(),
        icon: line.face.clone().unwrap_or_default(),
        pictured: line.face.is_some(),
        time: (&line.time).into(),
        has_body: !text.is_empty(),
        links: links.len() as i32,
        link: links.first().copied().unwrap_or_default().into(),
        body: StyledText::from_markdown(&text).unwrap_or_else(|error| {
            // our own escaping is at fault, not the message
            log::warn!("a message could not be styled: {error}");
            StyledText::from_plain_text(&body.line())
        }),
        edited: *edited,
        to_me: line.to_me,
        reply_author: if reply.is_some() { (&line.reply).into() } else { SharedString::new() },
        reply_text: reply.as_ref().map(|reply| (&reply.text).into()).unwrap_or_default(),
        replies: *replies as i32,
        files: ModelRc::new(VecModel::from(files)),
        reactions: ModelRc::new(VecModel::from(reactions)),
    }
}

impl App {
    /// Puts everything on screen that is not there already.
    pub fn render(&mut self) {
        self.render_look();
        self.render_rail();
        self.render_server();

        match self.view {
            View::Chat | View::Voice => self.render_conversation(),
            View::Inbox | View::People => self.render_leads(),
            View::Welcome | View::Settings => {}
        }

        let ui = self.ui();

        ui.set_inbox_unread(self.inbox.unread() as i32);
        ui.set_people_unread(self.people_unread() as i32);
        ui.set_front(self.front);
        ui.set_view(self.view);
    }

    fn render_look(&mut self) {
        let (colors, notifications) = {
            let registry = self.store.registry();

            (registry.settings.colors.clone(), registry.settings.notifications)
        };
        let look = Look::of(&colors);

        self.ui().set_notifications(notifications);

        if self.screen.look == Some(look) {
            return;
        }

        self.screen.look = Some(look);

        let theme = self.window.global::<Theme>();
        let color = |[r, g, b]: [u8; 3]| Color::from_rgb_u8(r, g, b);

        theme.set_dark(look.dark);
        theme.set_ground(color(look.ground));
        theme.set_rail(color(look.rail));
        theme.set_panel(color(look.panel));
        theme.set_raised(color(look.raised));
        theme.set_hover(color(look.hover));
        theme.set_line(color(look.line));
        theme.set_text(color(look.text));
        theme.set_dim(color(look.dim));
        theme.set_accent(color(look.accent));
        theme.set_on_accent(color(look.on_accent));
        theme.set_danger(color(look.danger));

        let ui = self.ui();

        ui.set_ground_hex((&colors.theme_color).into());
        ui.set_accent_hex((&colors.accent_color).into());

        let looks = presets()
            .into_iter()
            .map(|preset| ui::Choice {
                id: preset.id.into(),
                label: preset.label.into(),
                danger: false,
                on: preset.colors == colors,
            })
            .collect();

        self.screen.looks.sync(looks, Clone::clone);
    }

    fn logo(&self, entry: &Entry) -> Option<Image> {
        self.picture(&entry.origin, entry.icon_url.as_deref()?, FACE)
    }

    fn avatar(&self, entry: &Entry, server: &Server, user: i64) -> Option<Image> {
        self.picture(&entry.origin, server.now.users.get(&user)?.avatar.as_deref()?, FACE)
    }

    fn badge(&self, entry: &Entry) -> i32 {
        let muted: HashSet<i64> =
            self.store.registry().muted_for(&entry.id).into_iter().collect();

        self.servers.get(&entry.id).map_or(0, |server| {
            let open = self
                .reading(&entry.id)
                .filter(|place| !muted.contains(&place.channel))
                .map_or(0, |place| server.unread(place.channel));

            // what is being read is read, whatever the server has yet to hear
            i32::try_from(server.badge(&muted).saturating_sub(open)).unwrap_or(i32::MAX)
        })
    }

    fn render_rail(&mut self) {
        // one shape for both, so folders and servers can be told apart after the lock is let go
        let tiles: Vec<(Option<(String, String, bool)>, Vec<Entry>, bool)> = self
            .store
            .registry()
            .tiles()
            .into_iter()
            .map(|tile| match tile {
                Tile::Server { entry, in_folder } => (None, vec![entry.clone()], in_folder),
                Tile::Folder { folder, inside } => (
                    Some((folder.id.clone(), folder.name.clone(), folder.expanded)),
                    inside.into_iter().cloned().collect(),
                    false,
                ),
            })
            .collect();
        let here = |entry: &Entry| {
            self.entry.as_deref() == Some(entry.id.as_str())
                && matches!(self.view, View::Chat | View::Voice | View::Welcome)
        };
        let rows = tiles
            .iter()
            .filter_map(|(folder, entries, inside)| {
                let badge = entries.iter().map(|entry| self.badge(entry)).fold(0, i32::saturating_add);

                if let Some((id, name, expanded)) = folder {
                    let mut minis = entries.iter().map(|entry| {
                        let logo = self.logo(entry);

                        ui::Mini {
                            initials: initials(&entry.name).into(),
                            pictured: logo.is_some(),
                            icon: logo.unwrap_or_default(),
                        }
                    });
                    let mut next = || minis.next().unwrap_or_default();

                    return Some(ui::Tile {
                        id: id.into(),
                        name: name.into(),
                        initials: initials(name).into(),
                        badge: if *expanded { 0 } else { badge },
                        folder: true,
                        expanded: *expanded,
                        active: !expanded && entries.iter().any(here),
                        members: entries.len() as i32,
                        one: next(),
                        two: next(),
                        three: next(),
                        four: next(),
                        ..Default::default()
                    });
                }

                let entry = entries.first()?;
                let logo = self.logo(entry);

                Some(ui::Tile {
                    id: (&entry.id).into(),
                    name: (&entry.name).into(),
                    initials: initials(&entry.name).into(),
                    pictured: logo.is_some(),
                    icon: logo.unwrap_or_default(),
                    badge,
                    inside: *inside,
                    active: here(entry),
                    offline: self
                        .servers
                        .get(&entry.id)
                        .is_some_and(|server| matches!(server.status, Status::Offline(_))),
                    ..Default::default()
                })
            })
            .collect();

        self.screen.tiles.sync(rows, Clone::clone);
    }

    fn render_server(&mut self) {
        let entry = self.entry.as_deref().and_then(|id| self.store.registry().server(id).cloned());
        let Some((entry, server)) =
            entry.and_then(|entry| self.servers.get(&entry.id).map(|server| (entry, server)))
        else {
            self.screen.channels.sync(Vec::new(), Clone::clone);

            return;
        };
        let muted: HashSet<i64> = self.store.registry().muted_for(&entry.id).into_iter().collect();
        let reading = self.reading(&entry.id).map(|place| place.channel);
        let open = self
            .place
            .map(|place| place.channel)
            .filter(|_| matches!(self.view, View::Chat | View::Voice));
        let row = |kind, id: i64, name: &str| ChannelRow {
            kind,
            id: id as i32,
            name: name.into(),
            unread: if reading == Some(id) { 0 } else { server.unread(id) as i32 },
            muted: muted.contains(&id),
            active: open == Some(id),
            ..Default::default()
        };
        let person = |kind: ChannelRow, user: i64| {
            let avatar = self.avatar(&entry, server, user);

            ChannelRow {
                online: server.now.users.get(&user).is_some_and(|user| user.online),
                initials: initials(&kind.name).into(),
                pictured: avatar.is_some(),
                icon: avatar.unwrap_or_default(),
                ..kind
            }
        };
        let people = server.conversations();
        let dms_unread = people
            .iter()
            .filter(|dm| reading != Some(dm.channel) && !muted.contains(&dm.channel))
            .map(|dm| server.unread(dm.channel))
            .fold(0, u32::saturating_add);
        let mut rows = Vec::new();

        if self.sidebar_dms {
            rows.extend(people.iter().map(|dm| {
                person(row(RowKind::Person, dm.channel, &server.title(dm.channel)), dm.user)
            }));
        } else {
            for (category, channels) in server.sections() {
                let shut = category
                    .is_some_and(|category| self.shut.contains(&(entry.id.clone(), category.id)));

                rows.extend(category.map(|category| ChannelRow {
                    kind: RowKind::Heading,
                    id: category.id as i32,
                    name: (&category.name).into(),
                    shut,
                    ..Default::default()
                }));
                rows.extend(
                    channels
                        .iter()
                        .map(|channel| {
                            let kind = if channel.voice { RowKind::Voice } else { RowKind::Text };

                            row(kind, channel.id, &channel.name)
                        })
                        // a shut category still shows what is unread in it, and where the user is
                        .filter(|row| !shut || row.active || row.unread > 0 && !row.muted),
                );
            }
        }

        let mut members: Vec<_> = server.now.users.values().collect();

        members.sort_by_cached_key(|user| (!user.online, user.name.to_lowercase(), user.id));

        let members = members
            .into_iter()
            .map(|user| {
                person(
                    ChannelRow {
                        kind: RowKind::Person,
                        id: user.id as i32,
                        name: (&user.name).into(),
                        ..Default::default()
                    },
                    user.id,
                )
            })
            .collect();
        let me = server.now.users.get(&server.now.me).map_or_else(
            || entry.identity.clone().unwrap_or_default(),
            |user| user.name.clone(),
        );
        let my_face = self.avatar(&entry, server, server.now.me);

        let status = match &server.status {
            Status::Connecting => "Connecting…".to_string(),
            Status::Online => "Online".to_string(),
            Status::Offline(reason) => format!("Offline: {reason}"),
            Status::SignedOut(reason) => reason.clone(),
        };
        let ui = self.ui();

        ui.set_server_name((&entry.name).into());
        ui.set_server_status(status.into());
        ui.set_server_online(server.status == Status::Online);
        ui.set_server_signed_out(matches!(server.status, Status::SignedOut(_)));
        ui.set_sidebar_dms(self.sidebar_dms);
        ui.set_dms_unread(dms_unread as i32);
        ui.set_members_shown(self.members_shown);
        ui.set_me_initials(initials(&me).into());
        ui.set_me(me.into());
        ui.set_me_pictured(my_face.is_some());
        ui.set_me_icon(my_face.unwrap_or_default());
        self.screen.channels.sync(rows, Clone::clone);
        self.screen.members.sync(members, Clone::clone);
    }

    fn render_conversation(&mut self) {
        let Some((id, place)) = self.entry.clone().zip(self.place) else {
            return;
        };
        let Some(entry) = self.store.registry().server(&id).cloned() else {
            return;
        };
        let Some(typing_now) = self.servers.get_mut(&id).map(|server| server.typing(place)) else {
            return;
        };

        if !typing_now.is_empty() {
            // they fall silent without a word, so look again
            slint::Timer::single_shot(std::time::Duration::from_secs(2), || {
                crate::app::post(App::draw);
            });
        }

        let server = &self.servers[&id];
        let dm = server.is_dm(place.channel);
        let title = server.title(place.channel);
        let timeline = server.timelines.get(&place);
        let mention = self.screen.look.map(|look| hex(look.mention)).unwrap_or_default();
        let lines = timeline.map(|it| self.lines(&entry, server, &it.messages, &mention));
        let ui = self.ui();

        ui.set_title(title.into());
        ui.set_is_person(dm);
        ui.set_in_thread(place.thread.is_some());
        ui.set_topic(if place.thread.is_some() {
            "Thread".into()
        } else {
            server.now.channels.get(&place.channel).filter(|_| !dm).map_or_else(
                SharedString::new,
                |channel| (&channel.topic).into(),
            )
        });
        ui.set_typing(typing(&typing_now).into());
        ui.set_mode(match &self.mode {
            Mode::New => SharedString::new(),
            Mode::Reply { name, .. } => format!("Replying to {name}").into(),
            Mode::Edit { .. } => "Editing your message".into(),
        });
        ui.set_loading(timeline.is_none_or(|it| it.loading));
        ui.set_has_older(timeline.is_some_and(|it| it.older.is_some()));
        ui.set_trouble(
            timeline.and_then(|it| it.error.as_deref()).map(Into::into).unwrap_or_default(),
        );
        self.screen.messages.sync(lines.unwrap_or_default(), message_row);
    }

    fn lines(
        &self,
        entry: &Entry,
        server: &Server,
        messages: &[Message],
        mention: &str,
    ) -> Vec<Line> {
        let now = Local::now();
        let mut before: Option<&Message> = None;

        messages
            .iter()
            .map(|message| {
                let new_day = before.is_none_or(|before| {
                    local(before.created).date_naive() != local(message.created).date_naive()
                });
                let first = new_day
                    || message.reply.is_some()
                    || before.is_none_or(|before| {
                        before.author != message.author
                            || message.created.saturating_sub(before.created) > TOGETHER
                    });

                before = Some(message);

                Line {
                    day: if new_day { day(message.created, now) } else { String::new() },
                    first,
                    author: server.author(&message.author),
                    face: match &message.author {
                        Author::User(user) if first => self.avatar(entry, server, *user),
                        _ => None,
                    },
                    time: ago(message.created, now),
                    online: match &message.author {
                        Author::User(user) => {
                            server.now.users.get(user).is_some_and(|user| user.online)
                        }
                        _ => false,
                    },
                    reply: message
                        .reply
                        .as_ref()
                        .map(|reply| server.author(&reply.author))
                        .unwrap_or_default(),
                    to_me: server.mentions_me(message),
                    me: server.now.me,
                    pictures: message
                        .files
                        .iter()
                        .map(|Attachment { url, size, image, .. }| {
                            (*image && *size <= MAX_BYTES)
                                .then(|| self.picture(&entry.origin, url, PICTURE))
                                .flatten()
                        })
                        .collect(),
                    mention: mention.to_string(),
                    message: message.clone(),
                }
            })
            .collect()
    }

    fn people_unread(&self) -> u32 {
        let registry = self.store.registry();

        registry
            .servers
            .iter()
            .filter_map(|entry| Some((entry, self.servers.get(&entry.id)?)))
            .flat_map(|(entry, server)| {
                let muted = registry.muted_for(&entry.id);
                let reading = self.reading(&entry.id).map(|place| place.channel);

                server
                    .now
                    .conversations
                    .iter()
                    .filter(move |dm| !muted.contains(&dm.channel) && reading != Some(dm.channel))
                    .map(|dm| server.unread(dm.channel))
            })
            .fold(0, u32::saturating_add)
    }

    fn render_leads(&mut self) {
        let now = Local::now();
        let when = |at: u64| match local(at).date_naive() == now.date_naive() {
            true => clock(at),
            false => local(at).format("%-d %b").to_string(),
        };
        let entries = self.store.registry().servers.clone();
        let leads = if self.view == View::Inbox {
            self.inbox
                .notices
                .iter()
                .filter_map(|notice| {
                    let entry = entries.iter().find(|entry| entry.id == notice.entry)?;
                    let logo = self.logo(entry);

                    Some(Lead {
                        key: Target::Place(entry.id.clone(), notice.place).key().into(),
                        title: (&notice.author).into(),
                        place: match &notice.channel {
                            Some(channel) => format!("#{channel} on {}", entry.name),
                            None => format!("Direct message on {}", entry.name),
                        }
                        .into(),
                        text: (&notice.text).into(),
                        time: when(notice.at).into(),
                        unread: i32::from(notice.unread),
                        initials: initials(&entry.name).into(),
                        pictured: logo.is_some(),
                        icon: logo.unwrap_or_default(),
                    })
                })
                .collect()
        } else {
            let mut all: Vec<(u64, Lead)> = entries
                .iter()
                .filter_map(|entry| Some((entry, self.servers.get(&entry.id)?)))
                .flat_map(|(entry, server)| {
                    server.conversations().into_iter().map(move |dm| (entry, server, dm))
                })
                .map(|(entry, server, dm)| {
                    let name = server.title(dm.channel);
                    let avatar = self.avatar(entry, server, dm.user);
                    let place = Place { channel: dm.channel, thread: None };

                    (
                        dm.last,
                        Lead {
                            key: Target::Place(entry.id.clone(), place).key().into(),
                            title: (&name).into(),
                            place: (&entry.name).into(),
                            text: SharedString::new(),
                            time: if dm.last > 0 { when(dm.last).into() } else { "".into() },
                            unread: server.unread(dm.channel) as i32,
                            initials: initials(&name).into(),
                            pictured: avatar.is_some(),
                            icon: avatar.unwrap_or_default(),
                        },
                    )
                })
                .collect();

            all.sort_by_key(|(last, _)| std::cmp::Reverse(*last));

            all.into_iter().map(|(_, lead)| lead).collect()
        };

        self.screen.leads.sync(leads, Clone::clone);
    }

    /// A row of the switcher.
    pub fn found(&self, found: &Found) -> Lead {
        let id = match &found.target {
            Target::Server(id) | Target::Place(id, _) | Target::Person(id, _) => id,
        };
        let entry = self.store.registry().server(id).cloned();
        let picture = entry.and_then(|entry| {
            let server = self.servers.get(id)?;
            let partner = match &found.target {
                Target::Person(_, user) => Some(*user),
                Target::Place(_, place) => server
                    .now
                    .conversations
                    .iter()
                    .find(|dm| dm.channel == place.channel)
                    .map(|dm| dm.user),
                Target::Server(_) => None,
            };

            match partner {
                Some(user) => self.avatar(&entry, server, user),
                None => self.logo(&entry),
            }
        });

        Lead {
            key: found.target.key().into(),
            title: (&found.title).into(),
            place: (&found.place).into(),
            unread: found.unread as i32,
            initials: initials(&found.title).into(),
            pictured: picture.is_some(),
            icon: picture.unwrap_or_default(),
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::FACES;

    #[test]
    fn a_list_ends_as_asked_and_touches_only_what_changed() {
        let mut list: List<i32, i32> = List::new();
        let made = std::cell::Cell::new(0);

        for (rows, expected) in [
            (vec![1, 2, 3], 3),
            (vec![1, 2, 3, 4], 1),
            (vec![9, 8, 1, 2, 3, 4], 2),
            (vec![9, 8, 1, 7, 3, 4], 1),
            (vec![9, 4], 0),
            (vec![], 0),
            (vec![5, 5, 5], 3),
            (vec![5, 5], 0),
        ] {
            made.set(0);
            list.sync(rows.clone(), |row| {
                made.set(made.get() + 1);
                *row
            });

            assert_eq!(list.model.iter().collect::<Vec<_>>(), rows);
            assert_eq!(made.get(), expected, "{rows:?}");
        }
    }

    #[test]
    fn every_offered_emoji_has_a_face() {
        assert!(FACES.iter().all(|code| !face(code).starts_with(':')));
        assert_eq!(face("party-shark"), ":party-shark:");
    }

    #[test]
    fn words() {
        assert_eq!(initials("Reef Club"), "RC");
        assert_eq!(initials("éva"), "É");
        assert_eq!(initials("…"), "");

        let now = Local::now();
        let at = |minutes: i64| ago((now.timestamp_millis() - minutes * 60_000) as u64, now);

        assert_eq!(at(0), "less than a minute ago");
        assert_eq!(at(1), "1 minute ago");
        assert_eq!(at(14), "14 minutes ago");
        assert_eq!(at(61), "about 1 hour ago");
        assert_eq!(at(3 * 1440), "3 days ago");
        assert_eq!(size(2_500_000), "2.4 MB");
        assert_eq!(typing(&["Ana".into(), "Ben".into()]), "Ana and Ben are typing…");
    }
}
