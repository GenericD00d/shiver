//! What the app knows, with no window and no network: the registry on disk, each server as its
//! connection describes it, and the inbox. Everything here is plain data and can be tested so.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use shiver_core::{
    links::TrustedLink,
    model::{Colors, Folder, MutedChannel, NotifyLevel, default_true},
};

use crate::{
    net::{Place, Status},
    proto::{Author, Category, Channel, Conversation, Cursor, Event, Message, Page, Snapshot},
};

// --- on disk --------------------------------------------------------------------------------------

/// One account on one server. Holds no secret: those are in the keychain, under `id`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub origin: String,
    pub name: String,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub identity: Option<String>,
    #[serde(default)]
    pub folder_id: Option<String>,
    #[serde(default)]
    pub position: i32,
    #[serde(default)]
    pub notify: NotifyLevel,
    /// the user signed out: nothing signs this entry in again until they do
    #[serde(default)]
    pub signed_out: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(flatten)]
    pub colors: Colors,
    #[serde(default = "default_true")]
    pub notifications: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self { colors: Colors::default(), notifications: true }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Registry {
    pub servers: Vec<Entry>,
    pub folders: Vec<Folder>,
    pub muted: Vec<MutedChannel>,
    pub trusted: Vec<TrustedLink>,
    pub settings: Settings,
}

shiver_core::registry!(Registry, Entry);

/// A tile in the rail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tile<'a> {
    Server { entry: &'a Entry, in_folder: bool },
    /// `inside` is who is in it, shown or not
    Folder { folder: &'a Folder, inside: Vec<&'a Entry> },
}

impl Registry {
    /// The rail from top to bottom; a shut folder's servers are left out.
    pub fn tiles(&self) -> Vec<Tile<'_>> {
        let members = |id: &str| {
            let mut inside: Vec<&Entry> = self
                .servers
                .iter()
                .filter(|server| server.folder_id.as_deref() == Some(id))
                .collect();

            inside.sort_by_key(|server| server.position);

            inside
        };
        let mut top: Vec<(i32, Tile)> = self
            .servers
            .iter()
            .filter(|server| server.folder_id.is_none())
            .map(|entry| (entry.position, Tile::Server { entry, in_folder: false }))
            .chain(self.folders.iter().map(|folder| {
                (folder.position, Tile::Folder { folder, inside: members(&folder.id) })
            }))
            .collect();

        top.sort_by_key(|(position, _)| *position);

        top.into_iter()
            .flat_map(|(_, tile)| {
                let shown = match &tile {
                    Tile::Folder { folder, inside } if folder.expanded => inside
                        .iter()
                        .map(|entry| Tile::Server { entry, in_folder: true })
                        .collect(),
                    _ => Vec::new(),
                };

                std::iter::once(tile).chain(shown)
            })
            .collect()
    }

    /// Every server in rail order, folders open or not.
    pub fn ordered(&self) -> Vec<&Entry> {
        self.tiles()
            .into_iter()
            .flat_map(|tile| match tile {
                Tile::Server { in_folder: true, .. } => Vec::new(),
                Tile::Server { entry, .. } => vec![entry],
                Tile::Folder { inside, .. } => inside,
            })
            .collect()
    }

    /// Moves a server one place up or down: within its folder, or past a whole folder outside one.
    pub fn nudge(&mut self, id: &str, down: bool) {
        let Some(folder) = self.server(id).map(|server| server.folder_id.clone()) else {
            return;
        };
        // (position, is a folder, id) of everything it can change places with
        let mut row: Vec<(i32, bool, String)> = self
            .servers
            .iter()
            .filter(|server| server.folder_id == folder)
            .map(|server| (server.position, false, server.id.clone()))
            .collect();

        if folder.is_none() {
            row.extend(self.folders.iter().map(|f| (f.position, true, f.id.clone())));
        }

        row.sort();

        let Some(at) = row.iter().position(|(_, is_folder, item)| !is_folder && item == id) else {
            return;
        };
        let to = if down { at + 1 } else { at.wrapping_sub(1) };

        if to >= row.len() {
            return;
        }

        row.swap(at, to);

        for (position, (_, is_folder, item)) in row.iter().enumerate() {
            if *is_folder {
                for folder in self.folders.iter_mut().filter(|folder| folder.id == *item) {
                    folder.position = position as i32;
                }
            } else if let Some(server) = self.server_mut(item) {
                server.position = position as i32;
            }
        }
    }
}

// --- one server -----------------------------------------------------------------------------------

/// The newest messages kept for a conversation that is not open.
const KEPT: usize = 400;
/// Sharkord's own client signals typing about every three seconds.
const TYPING: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Timeline {
    pub messages: Vec<Message>,
    pub older: Option<Cursor>,
    /// a page has arrived since the last join, so events keep this current
    pub current: bool,
    pub loading: bool,
    pub error: Option<String>,
}

impl Timeline {
    fn put(&mut self, message: Message) {
        match self.messages.iter_mut().find(|known| known.id == message.id) {
            Some(known) => *known = message,
            None => {
                let key = (message.created, message.id);
                let at = self.messages.partition_point(|known| (known.created, known.id) < key);

                self.messages.insert(at, message);
            }
        }

        if self.messages.len() > KEPT * 2 {
            let cut = self.messages.len() - KEPT;

            self.messages.drain(..cut);
            self.older = self
                .messages
                .first()
                .map(|first| Cursor { created: first.created, id: first.id });
        }
    }

    pub fn page(&mut self, page: Page, fresh: bool) {
        self.loading = false;
        self.error = None;

        if fresh {
            self.messages = page.messages;
            self.current = true;
        } else {
            for message in page.messages {
                if !self.messages.iter().any(|known| known.id == message.id) {
                    let key = (message.created, message.id);
                    let at =
                        self.messages.partition_point(|known| (known.created, known.id) < key);

                    self.messages.insert(at, message);
                }
            }
        }

        self.older = page.older;
    }
}

#[derive(Debug)]
pub struct Server {
    pub status: Status,
    /// empty until the first join, then kept while offline
    pub now: Snapshot,
    pub timelines: HashMap<Place, Timeline>,
    typing: Vec<(Place, i64, Instant)>,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            status: Status::Connecting,
            now: Snapshot::default(),
            timelines: HashMap::new(),
            typing: Vec::new(),
        }
    }
}

impl Server {
    /// A join replaces everything but the history already read, which is stale until asked for again.
    pub fn joined(&mut self, snapshot: Snapshot) {
        self.now = snapshot;
        self.typing.clear();

        for timeline in self.timelines.values_mut() {
            timeline.current = false;
            timeline.loading = false;
        }
    }

    pub fn apply(&mut self, event: Event) {
        match event {
            Event::Posted(message) => {
                let place = Place { channel: message.channel, thread: message.parent };

                self.typing.retain(|(at, user, _)| {
                    !(*at == place && message.author == Author::User(*user))
                });

                if let Some(conversation) =
                    self.now.conversations.iter_mut().find(|dm| dm.channel == message.channel)
                {
                    conversation.last = conversation.last.max(message.created);
                } else if let Some(user) = self.partner(&message) {
                    // a conversation someone else began, or one the user closed: the server sends
                    // only its message
                    self.now.conversations.push(Conversation {
                        channel: message.channel,
                        user,
                        last: message.created,
                    });
                }

                if let Some(timeline) = self.timelines.get_mut(&place).filter(|it| it.current) {
                    timeline.put(message);
                }
            }
            Event::Changed(message) => {
                for timeline in self.timelines.values_mut() {
                    if let Some(known) = timeline.messages.iter_mut().find(|m| m.id == message.id) {
                        // an edit does not carry the count; its own event does
                        let replies = known.replies.max(message.replies);

                        *known = Message { replies, ..message.clone() };
                    }
                }
            }
            Event::Deleted { message, .. } => {
                for timeline in self.timelines.values_mut() {
                    timeline.messages.retain(|known| known.id != message);
                }
            }
            Event::Replies { message, count, .. } => {
                for timeline in self.timelines.values_mut() {
                    for known in timeline.messages.iter_mut().filter(|known| known.id == message) {
                        known.replies = count;
                    }
                }
            }
            Event::Typing { channel, parent, user } => {
                let place = Place { channel, thread: parent };

                self.typing.retain(|(at, who, _)| !(*at == place && *who == user));

                if user != self.now.me && self.typing.len() < 200 {
                    self.typing.push((place, user, Instant::now()));
                }
            }
            Event::UnreadBy { channel, delta } => {
                let count = self.now.unread.entry(channel).or_default();

                *count = (i64::from(*count) + delta.clamp(-1_000_000, 1_000_000))
                    .clamp(0, i64::from(u32::MAX)) as u32;
            }
            Event::Unread { channel, count } => {
                self.now.unread.insert(channel, count);
            }
            Event::Channel(channel) => {
                self.now.channels.insert(channel.id, channel);
            }
            Event::ChannelGone(id) => {
                self.now.channels.remove(&id);
                self.now.unread.remove(&id);
                self.now.conversations.retain(|dm| dm.channel != id);
                self.timelines.retain(|place, _| place.channel != id);
            }
            Event::Category(category) => {
                self.now.categories.insert(category.id, category);
            }
            Event::CategoryGone(id) => {
                self.now.categories.remove(&id);
            }
            Event::User(user) => {
                self.now.users.insert(user.id, user);
            }
            Event::UserOffline(id) => {
                if let Some(user) = self.now.users.get_mut(&id) {
                    user.online = false;
                }
            }
            Event::Conversation(conversation) => {
                self.now.conversations.retain(|dm| dm.channel != conversation.channel);
                self.now.conversations.push(conversation);
            }
            Event::ConversationGone(channel) => {
                self.now.conversations.retain(|dm| dm.channel != channel);
            }
            Event::ServerChanged => {}
        }
    }

    /// The other person in the direct-message channel `message` is in; `None` if it is not in one.
    /// Sharkord names those channels `DM - <user>:<user>`.
    fn partner(&self, message: &Message) -> Option<i64> {
        let channel = self.now.channels.get(&message.channel).filter(|channel| channel.dm)?;

        match message.author {
            Author::User(user) if user != self.now.me => Some(user),
            _ => channel
                .name
                .strip_prefix("DM - ")?
                .split(':')
                .filter_map(|id| id.parse().ok())
                .find(|id| *id != self.now.me),
        }
    }

    /// Who is typing in `place`, forgetting those who stopped.
    pub fn typing(&mut self, place: Place) -> Vec<String> {
        self.typing.retain(|(_, _, at)| at.elapsed() < TYPING);

        self.typing
            .iter()
            .filter(|(at, ..)| *at == place)
            .filter_map(|(_, user, _)| Some(self.now.users.get(user)?.name.clone()))
            .collect()
    }

    pub fn author(&self, author: &Author) -> String {
        match author {
            Author::User(id) => self.now.users.get(id).map(|user| user.name.clone()),
            Author::Plugin(id) => Some(id.clone()),
            Author::Unknown => None,
        }
        .unwrap_or_else(|| "Someone".into())
    }

    pub fn is_dm(&self, channel: i64) -> bool {
        self.now.channels.get(&channel).is_some_and(|channel| channel.dm)
            || self.now.conversations.iter().any(|dm| dm.channel == channel)
    }

    /// A channel's name as people know it: a DM's is the other person's.
    pub fn title(&self, channel: i64) -> String {
        if let Some(dm) = self.now.conversations.iter().find(|dm| dm.channel == channel) {
            return self.author(&Author::User(dm.user));
        }

        self.now
            .channels
            .get(&channel)
            .map_or_else(|| "a channel".into(), |channel| channel.name.clone())
    }

    pub fn unread(&self, channel: i64) -> u32 {
        self.now.unread.get(&channel).copied().unwrap_or(0)
    }

    /// What the server's badge says. A channel the user may no longer see does not count.
    pub fn badge(&self, muted: &HashSet<i64>) -> u32 {
        self.now
            .unread
            .iter()
            .filter(|(id, _)| !muted.contains(*id) && self.now.channels.contains_key(*id))
            .map(|(_, count)| *count)
            .fold(0, u32::saturating_add)
    }

    /// The channel list: each category with its channels, the uncategorised first.
    pub fn sections(&self) -> Vec<(Option<&Category>, Vec<&Channel>)> {
        let mut categories: Vec<_> = self.now.categories.values().collect();

        categories.sort_by_key(|category| (category.position, category.id));

        let within = |id: Option<i64>| {
            let mut channels: Vec<&Channel> = self
                .now
                .channels
                .values()
                .filter(|channel| {
                    !channel.dm
                        && match channel.category {
                            Some(own) if self.now.categories.contains_key(&own) => Some(own) == id,
                            _ => id.is_none(),
                        }
                })
                .collect();

            channels.sort_by_key(|channel| (channel.position, channel.id));

            channels
        };

        std::iter::once((None, within(None)))
            .chain(
                categories
                    .iter()
                    .map(|category| (Some(*category), within(Some(category.id)))),
            )
            .filter(|(_, channels)| !channels.is_empty())
            .collect()
    }

    /// Conversations, the latest first.
    pub fn conversations(&self) -> Vec<&Conversation> {
        let mut all: Vec<&Conversation> = self.now.conversations.iter().collect();

        all.sort_by_key(|dm| std::cmp::Reverse((dm.last, dm.channel)));

        all
    }

    pub fn mentions_me(&self, message: &Message) -> bool {
        let mentions = &message.body.mentions;
        let roles = self.now.users.get(&self.now.me).map(|me| me.roles.as_slice()).unwrap_or(&[]);

        mentions.users.contains(&self.now.me) || mentions.roles.iter().any(|role| roles.contains(role))
    }
}

// --- going somewhere by name ----------------------------------------------------------------------

/// Somewhere the user can go. Rows on screen carry one as text, so it can be read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Server(String),
    Place(String, Place),
    /// someone there may be no conversation with yet
    Person(String, i64),
}

impl Target {
    pub fn key(&self) -> String {
        match self {
            Self::Server(entry) => format!("s|{entry}"),
            Self::Place(entry, Place { channel, thread }) => {
                format!("c|{entry}|{channel}|{}", thread.unwrap_or(0))
            }
            Self::Person(entry, user) => format!("u|{entry}|{user}"),
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        let parts: Vec<&str> = key.split('|').collect();

        match parts.as_slice() {
            ["s", entry] => Some(Self::Server((*entry).into())),
            ["u", entry, user] => Some(Self::Person((*entry).into(), user.parse().ok()?)),
            ["c", entry, channel, thread] => Some(Self::Place(
                (*entry).into(),
                Place {
                    channel: channel.parse().ok()?,
                    thread: thread.parse().ok().filter(|thread| *thread != 0),
                },
            )),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub target: Target,
    pub title: String,
    pub place: String,
    pub unread: u32,
}

/// How well `name` answers `query` (both lowercase): the lower the better, `None` for not at all.
fn rank(name: &str, query: &str) -> Option<u8> {
    if name == query {
        Some(0)
    } else if name.starts_with(query) {
        Some(1)
    } else if name
        .match_indices(query)
        .any(|(at, _)| !name[..at].ends_with(|before: char| before.is_alphanumeric()))
    {
        Some(2)
    } else {
        name.contains(query).then_some(3)
    }
}

/// The best matches over every server. Nothing typed gives what is unread, then the servers.
pub fn find(
    registry: &Registry,
    servers: &HashMap<String, Server>,
    query: &str,
    most: usize,
) -> Vec<Found> {
    let query = query.trim().trim_start_matches(['#', '@']).to_lowercase();
    let mut all: Vec<(u8, Found)> = Vec::new();

    for entry in registry.ordered() {
        let muted: HashSet<i64> = registry.muted_for(&entry.id).into_iter().collect();
        let mut offer = |target, title: String, place: String, unread: u32| {
            let rank = match &target {
                _ if !query.is_empty() => rank(&title.to_lowercase(), &query),
                Target::Server(_) => Some(1),
                _ => (unread > 0).then_some(0),
            };

            if let Some(rank) = rank {
                all.push((rank, Found { target, title, place, unread }));
            }
        };

        if let Some(server) = servers.get(&entry.id) {
            let unread = |id| if muted.contains(&id) { 0 } else { server.unread(id) };
            let place = |channel| Target::Place(entry.id.clone(), Place { channel, thread: None });

            for dm in server.conversations() {
                offer(
                    place(dm.channel),
                    server.title(dm.channel),
                    format!("Direct message · {}", entry.name),
                    unread(dm.channel),
                );
            }

            for channel in server.sections().into_iter().flat_map(|(_, channels)| channels) {
                // calls are not this client's to open
                if !channel.voice {
                    offer(
                        place(channel.id),
                        channel.name.clone(),
                        entry.name.clone(),
                        unread(channel.id),
                    );
                }
            }

            let mut people: Vec<_> = server
                .now
                .users
                .values()
                .filter(|user| {
                    user.id != server.now.me
                        && !server.now.conversations.iter().any(|dm| dm.user == user.id)
                })
                .collect();

            people.sort_by_key(|user| user.id);

            for user in people {
                offer(
                    Target::Person(entry.id.clone(), user.id),
                    user.name.clone(),
                    format!("Person on {}", entry.name),
                    0,
                );
            }
        }

        offer(Target::Server(entry.id.clone()), entry.name.clone(), "Server".into(), 0);
    }

    // stable, so equals stay in rail order
    all.sort_by_key(|(rank, found)| (*rank, found.unread == 0));
    all.truncate(most);

    all.into_iter().map(|(_, found)| found).collect()
}

// --- the inbox ------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub id: i32,
    pub entry: String,
    pub place: Place,
    pub message: i64,
    pub author: String,
    /// `None` for a direct message
    pub channel: Option<String>,
    pub text: String,
    pub at: u64,
    pub unread: bool,
}

/// What arrived on every server since the app started, the latest first.
#[derive(Debug, Default)]
pub struct Inbox {
    pub notices: VecDeque<Notice>,
    next: i32,
}

const INBOX: usize = 300;

impl Inbox {
    /// Files a new message, if it is one to tell the user about. `reading`: they are looking at it.
    pub fn arrived(
        &mut self,
        entry: &Entry,
        server: &Server,
        muted: &HashSet<i64>,
        message: &Message,
        reading: bool,
    ) -> Option<&Notice> {
        let dm = server.is_dm(message.channel);

        if reading
            || message.author == Author::User(server.now.me)
            || muted.contains(&message.channel)
            || !entry.notify.allows(dm, server.mentions_me(message))
        {
            return None;
        }

        let text = message.body.line();

        self.next = self.next.wrapping_add(1);
        self.notices.truncate(INBOX - 1);
        self.notices.push_front(Notice {
            id: self.next,
            entry: entry.id.clone(),
            place: Place { channel: message.channel, thread: message.parent },
            message: message.id,
            author: server.author(&message.author),
            channel: (!dm).then(|| server.title(message.channel)),
            text: if text.is_empty() {
                "Sent an attachment".into()
            } else {
                shiver_core::text::clamp(text, 240)
            },
            at: message.created,
            unread: true,
        });

        self.notices.front()
    }

    /// Marks read what `channel` (or the whole server) left here.
    pub fn read(&mut self, entry: &str, channel: Option<i64>) {
        for notice in self.notices.iter_mut().filter(|notice| {
            notice.entry == entry && channel.is_none_or(|channel| notice.place.channel == channel)
        }) {
            notice.unread = false;
        }
    }

    /// A message that was deleted is not news any more.
    pub fn gone(&mut self, entry: &str, message: i64) {
        self.notices.retain(|notice| notice.entry != entry || notice.message != message);
    }

    /// Forgets a server that was removed.
    pub fn forget(&mut self, entry: &str) {
        self.notices.retain(|notice| notice.entry != entry);
    }

    pub fn unread(&self) -> usize {
        self.notices.iter().filter(|notice| notice.unread).count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{html, proto::{Category, User}};

    fn entry(id: &str, folder: Option<&str>, position: i32) -> Entry {
        Entry {
            id: id.into(),
            origin: "https://a.example".into(),
            name: id.into(),
            icon_url: None,
            identity: None,
            folder_id: folder.map(Into::into),
            position,
            notify: NotifyLevel::All,
            signed_out: false,
        }
    }

    fn registry() -> Registry {
        Registry {
            servers: vec![entry("a", None, 0), entry("c", Some("f"), 1), entry("b", Some("f"), 0), entry("d", None, 2)],
            folders: vec![Folder { id: "f".into(), name: "F".into(), position: 1, expanded: false }],
            ..Registry::default()
        }
    }

    fn ids(registry: &Registry) -> Vec<&str> {
        registry.ordered().into_iter().map(|entry| entry.id.as_str()).collect()
    }

    fn message(id: i64, user: i64, html: &str) -> Message {
        Message {
            id,
            channel: 1,
            author: Author::User(user),
            body: html::parse(html),
            created: id as u64 * 10,
            ..Message::default()
        }
    }

    fn server() -> Server {
        let mut server = Server::default();

        server.joined(Snapshot {
            me: 1,
            users: [(1, "Me", vec![5]), (2, "Ana", vec![])]
                .map(|(id, name, roles)| (id, User { id, name: name.into(), roles, ..User::default() }))
                .into(),
            channels: [(1, false, Some(9)), (2, true, None), (3, false, Some(404))]
                .map(|(id, dm, category)| {
                    (id, Channel { id, name: format!("c{id}"), dm, category, ..Channel::default() })
                })
                .into(),
            categories: [(9, Category { id: 9, name: "Talk".into(), position: 0 })].into(),
            conversations: vec![Conversation { channel: 2, user: 2, last: 5 }],
            ..Snapshot::default()
        });

        server
    }

    #[test]
    fn the_rail_follows_its_order_and_folders() {
        let mut registry = registry();

        assert_eq!(ids(&registry), ["a", "b", "c", "d"]);
        assert_eq!(registry.tiles().len(), 3, "a shut folder hides its servers");

        registry.folders[0].expanded = true;
        assert_eq!(registry.tiles().len(), 5);

        registry.nudge("a", true);
        assert_eq!(ids(&registry), ["b", "c", "a", "d"], "past the whole folder");
        registry.nudge("b", true);
        assert_eq!(ids(&registry), ["c", "b", "a", "d"], "within it");
        registry.nudge("b", true);
        registry.nudge("d", true);
        assert_eq!(ids(&registry), ["c", "b", "a", "d"], "and never out of either end");
    }

    /// SECURITY: nothing in the file that names the servers can hold a secret.
    #[test]
    fn the_registry_has_no_place_for_a_session_or_password() {
        let json = serde_json::to_string(&registry()).unwrap().to_lowercase();

        for word in ["token", "password", "secret", "session"] {
            assert!(!json.contains(word), "{word}");
        }

        assert_eq!(serde_json::from_str::<Registry>("{}").unwrap(), Registry::default());
    }

    #[test]
    fn a_timeline_keeps_order_whatever_order_things_arrive() {
        let mut timeline = Timeline::default();

        timeline.page(Page { messages: vec![message(3, 2, "c")], older: Some(Cursor { created: 30, id: 3 }) }, true);
        timeline.put(message(5, 2, "e"));
        timeline.put(message(4, 2, "d"));
        timeline.put(message(5, 2, "e!"));
        timeline.page(Page { messages: vec![message(1, 2, "a"), message(3, 2, "c")], older: None }, false);

        let read: Vec<_> = timeline.messages.iter().map(|m| (m.id, m.body.line())).collect();

        assert_eq!(read, [(1, "a".into()), (3, "c".into()), (4, "d".into()), (5, "e!".into())]);
        assert_eq!(timeline.older, None);
    }

    #[test]
    fn a_long_stay_does_not_keep_every_message() {
        let mut timeline = Timeline { current: true, ..Timeline::default() };

        for id in 1..=(KEPT as i64 * 2 + 1) {
            timeline.put(message(id, 2, "x"));
        }

        assert_eq!(timeline.messages.len(), KEPT);
        // and what was dropped can be asked for again
        assert_eq!(timeline.older.unwrap().id, timeline.messages[0].id);
    }

    #[test]
    fn events_reach_the_open_history() {
        let mut server = server();
        let place = Place { channel: 1, thread: None };

        server.timelines.entry(place).or_default().page(Page::default(), true);
        server.apply(Event::Typing { channel: 1, parent: None, user: 2 });
        assert_eq!(server.typing(place), ["Ana"]);

        server.apply(Event::Posted(message(1, 2, "one")));
        assert!(server.typing(place).is_empty(), "sending ends the typing");

        server.apply(Event::Replies { channel: 1, message: 1, count: 3 });
        server.apply(Event::Changed(message(1, 2, "one!")));

        let known = &server.timelines[&place].messages[0];

        assert_eq!((known.body.line().as_str(), known.replies), ("one!", 3));

        // a thread's reply is not the channel's
        server.apply(Event::Posted(Message { parent: Some(1), ..message(2, 2, "two") }));
        assert_eq!(server.timelines[&place].messages.len(), 1);

        server.apply(Event::Deleted { channel: 1, message: 1 });
        assert!(server.timelines[&place].messages.is_empty());

        // after a reconnect, history that may have gaps is not added to
        server.joined(Snapshot::default());
        server.apply(Event::Posted(message(9, 2, "nine")));
        assert!(server.timelines[&place].messages.is_empty());
    }

    #[test]
    fn a_conversation_begins_with_its_first_message() {
        let mut server = server();
        let dm = Channel { id: 7, dm: true, name: "DM - 2:1".into(), ..Channel::default() };

        server.apply(Event::Channel(dm));
        server.apply(Event::ConversationGone(7));
        assert!(server.conversations().iter().all(|dm| dm.channel != 7));

        // mine, sent from another device: the name says who it is to
        server.apply(Event::Posted(Message { channel: 7, ..message(1, 1, "hi") }));
        assert_eq!(server.title(7), "Ana");

        server.apply(Event::ConversationGone(7));
        server.apply(Event::Posted(Message { channel: 7, ..message(2, 2, "hi") }));
        assert_eq!(server.conversations()[0].user, 2);

        server.apply(Event::Posted(message(3, 2, "hi")));
        assert_eq!(server.conversations().len(), 2, "a channel's message begins none");
    }

    #[test]
    fn unread_counts_only_channels_that_are_there_and_not_muted() {
        let mut server = server();

        server.apply(Event::UnreadBy { channel: 1, delta: 2 });
        server.apply(Event::UnreadBy { channel: 2, delta: 1 });
        server.apply(Event::UnreadBy { channel: 99, delta: 7 });
        assert_eq!(server.badge(&HashSet::new()), 3);
        assert_eq!(server.badge(&[1].into()), 1);

        server.apply(Event::UnreadBy { channel: 1, delta: -9 });
        server.apply(Event::Unread { channel: 2, count: 0 });
        assert_eq!(server.badge(&HashSet::new()), 0);
    }

    #[test]
    fn a_channel_in_a_category_that_is_gone_is_still_listed() {
        let server = server();
        let sections = server.sections();

        assert_eq!(sections.len(), 2);
        assert_eq!((sections[0].0, sections[0].1[0].id), (None, 3));
        assert_eq!((sections[1].0, sections[1].1[0].id), (Some("Talk"), 1));
        assert_eq!(server.title(2), "Ana");
    }

    #[test]
    fn the_inbox_takes_only_what_the_user_asked_to_hear() {
        let server = server();
        let mut inbox = Inbox::default();
        let none = HashSet::new();
        let mut entry = entry("a", None, 0);

        let hello = message(1, 2, "hello");
        let role = message(2, 2, "<span data-type=\"role-mention\" data-role-id=\"5\">@mods</span>");
        let dm = Message { channel: 2, ..message(3, 2, "psst") };

        assert!(inbox.arrived(&entry, &server, &none, &message(9, 1, "mine"), false).is_none());
        assert!(inbox.arrived(&entry, &server, &none, &hello, true).is_none());
        assert!(inbox.arrived(&entry, &server, &[1].into(), &hello, false).is_none());
        assert!(inbox.arrived(&entry, &server, &none, &hello, false).is_some());

        entry.notify = NotifyLevel::Mentions;
        assert!(inbox.arrived(&entry, &server, &none, &hello, false).is_none());
        assert!(inbox.arrived(&entry, &server, &none, &role, false).is_some());

        entry.notify = NotifyLevel::Dms;
        assert!(inbox.arrived(&entry, &server, &none, &role, false).is_none());

        let notice = inbox.arrived(&entry, &server, &none, &dm, false).unwrap();

        assert_eq!((notice.author.as_str(), &notice.channel), ("Ana", &None));
        assert_eq!(inbox.unread(), 3);
        inbox.read("a", Some(2));
        assert_eq!(inbox.unread(), 2);
        inbox.read("a", None);
        assert_eq!(inbox.unread(), 0);
    }

    #[test]
    fn a_target_survives_the_trip_through_a_row() {
        let there = Place { channel: 3, thread: Some(9) };

        for target in [
            Target::Server("a".into()),
            Target::Person("a".into(), 4),
            Target::Place("a".into(), there),
            Target::Place("a".into(), Place { thread: None, ..there }),
        ] {
            assert_eq!(Target::from_key(&target.key()), Some(target));
        }

        assert_eq!(Target::from_key("c|a|x|0"), None);
    }

    #[test]
    fn finding_prefers_the_start_of_a_name_and_then_of_a_word() {
        assert_eq!(rank("general", "general"), Some(0));
        assert_eq!(rank("general", "gen"), Some(1));
        assert_eq!(rank("off-general", "gen"), Some(2));
        assert_eq!(rank("regenerate", "gen"), Some(3));
        assert_eq!(rank("general", "voice"), None);
    }

    #[test]
    fn finding_covers_people_channels_and_servers() {
        let registry = Registry { servers: vec![entry("a", None, 0)], ..Registry::default() };
        let servers = HashMap::from([("a".to_string(), server())]);
        let titles = |query| -> Vec<String> {
            find(&registry, &servers, query, 8).into_iter().map(|found| found.title).collect()
        };

        assert!(titles("ana").contains(&"Ana".to_string()));
        assert_eq!(titles("").last(), Some(&registry.servers[0].name));
        assert!(titles("nothing like this").is_empty());
    }
}
