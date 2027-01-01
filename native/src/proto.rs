//! Sharkord's tRPC-over-WebSocket protocol: frames, and the payloads this client reads and writes.
//! Checked against Sharkord 0.0.35 (`tests/live.rs`).
//!
//! Everything here comes from a server nobody vetted: fields that are missing or the wrong type
//! read as absent, names are cleaned before they are shown, and lists are bounded.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use shiver_core::{probe::public_file_url, text};

use crate::html;

/// The companion plugin's id on a server.
pub const PLUGIN_ID: &str = "shiver";

pub const PAGE: usize = 50;

/// The longest name shown for anything a server names.
const MAX_NAME: usize = 64;
const MAX_LIST: usize = 20_000;

pub const SUBSCRIPTIONS: [&str; 19] = [
    "messages.onNew",
    "messages.onUpdate",
    "messages.onDelete",
    "messages.onTyping",
    "messages.onThreadReplyCountUpdate",
    "channels.onReadStateDelta",
    "channels.onReadStateUpdate",
    "channels.onCreate",
    "channels.onUpdate",
    "channels.onDelete",
    "categories.onCreate",
    "categories.onUpdate",
    "categories.onDelete",
    "users.onCreate",
    "users.onUpdate",
    "users.onJoin",
    "users.onLeave",
    "dms.onConversationUpdate",
    "others.onServerSettingsUpdate",
];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Channel {
    pub id: i64,
    pub name: String,
    pub topic: String,
    pub category: Option<i64>,
    pub position: i64,
    pub voice: bool,
    pub dm: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Category {
    pub id: i64,
    pub name: String,
    pub position: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct User {
    pub id: i64,
    pub name: String,
    pub online: bool,
    pub avatar: Option<String>,
    pub roles: Vec<i64>,
}

/// A direct-message conversation: its channel and the other person.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conversation {
    pub channel: i64,
    pub user: i64,
    pub last: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub size: u64,
    pub url: String,
    pub image: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub author: Author,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Author {
    User(i64),
    Plugin(String),
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Message {
    pub id: i64,
    pub channel: i64,
    pub author: Author,
    pub body: html::Body,
    pub created: u64,
    pub edited: bool,
    pub editable: bool,
    /// the message this one replies to in a thread
    pub parent: Option<i64>,
    pub reply: Option<Reply>,
    pub replies: u32,
    pub files: Vec<Attachment>,
    /// each emoji, and who reacted with it, in the order they first appeared
    pub reactions: Vec<(String, Vec<i64>)>,
}

/// Where a page of history left off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub created: u64,
    pub id: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    /// oldest first
    pub messages: Vec<Message>,
    pub older: Option<Cursor>,
}

/// What a join says: the whole state later events change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub me: i64,
    pub name: Option<String>,
    pub channels: HashMap<i64, Channel>,
    pub categories: HashMap<i64, Category>,
    pub users: HashMap<i64, User>,
    pub conversations: Vec<Conversation>,
    pub unread: HashMap<i64, u32>,
    /// the companion plugin is there
    pub plugin: bool,
    /// the channels the plugin says this user muted, on any device
    pub mutes: Option<HashSet<i64>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Posted(Message),
    Changed(Message),
    Deleted { channel: i64, message: i64 },
    Typing { channel: i64, parent: Option<i64>, user: i64 },
    Replies { channel: i64, message: i64, count: u32 },
    UnreadBy { channel: i64, delta: i64 },
    Unread { channel: i64, count: u32 },
    Channel(Channel),
    ChannelGone(i64),
    Category(Category),
    CategoryGone(i64),
    User(User),
    UserOffline(i64),
    Conversation(Conversation),
    ConversationGone(i64),
    ServerChanged,
}

// --- reading json ---------------------------------------------------------------------------------

/// A whole number, as JavaScript may write it (`3.0`).
fn int(value: &Value, key: &str) -> Option<i64> {
    let value = value.get(key)?;

    value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|number| number.fract() == 0.0 && number.abs() < 9e15)
            .map(|number| number as i64)
    })
}

fn time(value: &Value, key: &str) -> Option<u64> {
    value
        .get(key)?
        .as_f64()
        .filter(|at| (0.0..9e15).contains(at))
        .map(|at| at as u64)
}

fn string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str()
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn list<'a>(value: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_LIST)
}

/// A name a server gave something: one line, nothing invisible, bounded.
fn name(value: &Value, key: &str) -> String {
    let raw = string(value, key).unwrap_or_default();
    let line: String = raw
        .chars()
        .map(|character| if character.is_control() { ' ' } else { character })
        .collect();
    let line = text::clamp(line.trim().to_string(), MAX_NAME);

    if line.is_empty() { "unnamed".into() } else { line }
}

fn file_url(origin: &str, file: &Value) -> Option<String> {
    let token = string(file, "_accessToken");

    public_file_url(
        origin,
        string(file, "name")?,
        token.map(|token| (token, time(file, "_accessTokenExpiresAt"))),
    )
}

pub fn channel(value: &Value) -> Option<Channel> {
    Some(Channel {
        id: int(value, "id")?,
        name: name(value, "name"),
        topic: string(value, "topic").map(|topic| html::parse(topic).line()).unwrap_or_default(),
        category: int(value, "categoryId"),
        position: int(value, "position").unwrap_or(0),
        voice: string(value, "type") == Some("VOICE"),
        dm: flag(value, "isDm"),
    })
}

pub fn category(value: &Value) -> Option<Category> {
    Some(Category {
        id: int(value, "id")?,
        name: name(value, "name"),
        position: int(value, "position").unwrap_or(0),
    })
}

pub fn user(value: &Value, origin: &str) -> Option<User> {
    Some(User {
        id: int(value, "id")?,
        name: name(value, "name"),
        online: string(value, "status").is_some_and(|status| status != "offline"),
        avatar: value.get("avatar").and_then(|file| file_url(origin, file)),
        roles: list(value, "roleIds").filter_map(Value::as_i64).collect(),
    })
}

/// None for a conversation held by a plugin, or one the user closed and nobody has written in since.
pub fn conversation(value: &Value) -> Option<Conversation> {
    let last = time(value, "lastMessageAt").unwrap_or(0);

    if time(value, "closedAt").is_some_and(|closed| last <= closed) {
        return None;
    }

    Some(Conversation {
        channel: int(value, "channelId")?,
        user: int(value, "userId")?,
        last,
    })
}

fn author(value: &Value) -> Author {
    match (string(value, "pluginId"), int(value, "userId")) {
        (Some(plugin), _) => Author::Plugin(text::clamp(plugin.to_string(), MAX_NAME)),
        (None, Some(user)) => Author::User(user),
        (None, None) => Author::Unknown,
    }
}

fn attachment(value: &Value, origin: &str) -> Option<Attachment> {
    let mime = string(value, "mimeType").unwrap_or_default();

    Some(Attachment {
        name: name(value, "originalName"),
        size: time(value, "size").unwrap_or(0),
        url: file_url(origin, value)?,
        image: matches!(mime, "image/png" | "image/jpeg" | "image/gif" | "image/webp"),
    })
}

pub fn message(value: &Value, origin: &str) -> Option<Message> {
    let mut reactions: Vec<(String, Vec<i64>)> = Vec::new();

    for reaction in list(value, "reactions").take(1_000) {
        let (Some(emoji), Some(user)) = (string(reaction, "emoji"), int(reaction, "userId")) else {
            continue;
        };

        match reactions.iter_mut().find(|(known, _)| known == emoji) {
            Some((_, users)) => users.push(user),
            None => reactions.push((text::clamp(emoji.to_string(), 32), vec![user])),
        }
    }

    Some(Message {
        id: int(value, "id")?,
        channel: int(value, "channelId")?,
        author: author(value),
        body: html::parse(string(value, "content").unwrap_or_default()),
        created: time(value, "createdAt").unwrap_or(0),
        edited: value.get("editedAt").is_some_and(Value::is_number),
        editable: value.get("editable").and_then(Value::as_bool).unwrap_or(true),
        parent: int(value, "parentMessageId"),
        reply: value.get("replyTo").filter(|reply| reply.is_object()).map(|reply| Reply {
            author: author(reply),
            text: text::clamp(
                html::parse(string(reply, "content").unwrap_or_default()).line(),
                120,
            ),
        }),
        replies: int(value, "replyCount").unwrap_or(0).clamp(0, 1_000_000) as u32,
        files: list(value, "files")
            .take(50)
            .filter_map(|file| attachment(file, origin))
            .collect(),
        reactions,
    })
}

pub fn page(value: &Value, origin: &str) -> Page {
    let mut messages: Vec<Message> = list(value, "messages")
        .take(PAGE * 2)
        .filter_map(|entry| message(entry, origin))
        .collect();

    messages.sort_by_key(|message| (message.created, message.id));

    Page {
        messages,
        older: value.get("nextCursor").and_then(|cursor| {
            Some(Cursor {
                created: time(cursor, "createdAt")?,
                id: int(cursor, "id")?,
            })
        }),
    }
}

pub fn snapshot(value: &Value, origin: &str) -> Option<Snapshot> {
    Some(Snapshot {
        me: int(value, "ownUserId")?,
        name: string(value, "serverName").and_then(text::presentable_name),
        channels: list(value, "channels")
            .filter_map(channel)
            .map(|channel| (channel.id, channel))
            .collect(),
        categories: list(value, "categories")
            .filter_map(category)
            .map(|category| (category.id, category))
            .collect(),
        users: list(value, "users")
            .filter_map(|entry| user(entry, origin))
            .map(|user| (user.id, user))
            .collect(),
        conversations: list(value, "directMessages").filter_map(conversation).collect(),
        unread: value
            .get("readStates")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(channel, count)| {
                Some((channel.parse().ok()?, count.as_f64()?.clamp(0.0, 1e9) as u32))
            })
            .collect(),
        plugin: list(value, "pluginsMetadata")
            .any(|plugin| string(plugin, "pluginId") == Some(PLUGIN_ID)),
        mutes: None,
    })
}

/// The muted channels in the companion plugin's row.
pub fn mutes(row: &Value) -> Option<HashSet<i64>> {
    row.get("mutedChannels")?;

    Some(list(row, "mutedChannels").filter_map(Value::as_i64).filter(|id| *id > 0).collect())
}

/// What `path`'s subscription delivered.
pub fn event(path: &str, data: &Value, origin: &str) -> Option<Event> {
    Some(match path {
        "messages.onNew" => Event::Posted(message(data, origin)?),
        "messages.onUpdate" => Event::Changed(message(data, origin)?),
        "messages.onDelete" => Event::Deleted {
            channel: int(data, "channelId")?,
            message: int(data, "messageId")?,
        },
        "messages.onTyping" => Event::Typing {
            channel: int(data, "channelId")?,
            parent: int(data, "parentMessageId"),
            user: int(data, "userId")?,
        },
        "messages.onThreadReplyCountUpdate" => Event::Replies {
            channel: int(data, "channelId")?,
            message: int(data, "messageId")?,
            count: int(data, "replyCount")?.clamp(0, 1_000_000) as u32,
        },
        "channels.onReadStateDelta" | "channels.onReadStateUpdate" => {
            let channel = int(data, "channelId")?;

            match int(data, "delta") {
                Some(delta) => Event::UnreadBy { channel, delta },
                None => Event::Unread {
                    channel,
                    count: int(data, "count")?.clamp(0, 1_000_000_000) as u32,
                },
            }
        }
        "channels.onCreate" | "channels.onUpdate" => Event::Channel(channel(data)?),
        "channels.onDelete" => Event::ChannelGone(data.as_i64()?),
        "categories.onCreate" | "categories.onUpdate" => Event::Category(category(data)?),
        "categories.onDelete" => Event::CategoryGone(data.as_i64()?),
        "users.onCreate" | "users.onUpdate" | "users.onJoin" => Event::User(user(data, origin)?),
        "users.onLeave" => Event::UserOffline(data.as_i64()?),
        "dms.onConversationUpdate" => match conversation(data) {
            Some(conversation) => Event::Conversation(conversation),
            None => Event::ConversationGone(int(data, "channelId")?),
        },
        "others.onServerSettingsUpdate" => Event::ServerChanged,
        _ => return None,
    })
}

// --- frames ---------------------------------------------------------------------------------------

/// The websocket address for an https origin. wss only: the first frame carries the session.
pub fn socket_url(origin: &str) -> Option<String> {
    origin
        .strip_prefix("https://")
        .filter(|host| !host.is_empty() && !host.contains(['/', '?', '#', '@']))
        .map(|host| format!("wss://{host}/?connectionParams=1"))
}

pub fn authenticate(token: &str) -> String {
    json!({ "method": "connectionParams", "data": { "token": token } }).to_string()
}

/// One tRPC request. A void procedure refuses a `null` input, so `Value::Null` leaves it out.
pub fn request(id: u64, method: &str, path: &str, input: Value) -> String {
    let mut params = json!({ "path": path });

    if !input.is_null() {
        params["input"] = input;
    }

    json!({ "id": id, "jsonrpc": "2.0", "method": method, "params": params }).to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Data(Value),
    /// a subscription began, or ended
    Notice,
    Failed {
        message: String,
        /// asked too often, rather than not allowed
        busy: bool,
    },
}

/// The id an [`Answer::Failed`] carries when it is about the connection rather than a request:
/// how a session the server will not have is refused (with a `null` id, before any answer).
pub const CONNECTION: u64 = 0;

pub fn answer(frame: &str) -> Option<(u64, Answer)> {
    let mut value: Value = serde_json::from_str(frame).ok()?;
    let id = match value.get("id")? {
        Value::Null if value.get("error").is_some() => CONNECTION,
        id => id.as_u64()?,
    };

    if let Some(error) = value.get("error") {
        return Some((
            id,
            Answer::Failed {
                message: string(error, "message")
                    .and_then(text::presentable)
                    .unwrap_or_else(|| "The server refused the request".into()),
                busy: error.get("code").and_then(Value::as_i64) == Some(-32029),
            },
        ));
    }

    let result = value.get_mut("result")?;

    Some((
        id,
        match string(result, "type") {
            Some("started" | "stopped") => Answer::Notice,
            // taken, not cloned: a join can be megabytes
            _ => Answer::Data(result.get_mut("data").map(Value::take).unwrap_or_default()),
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "https://chat.example";

    #[test]
    fn sockets_are_wss_only() {
        assert_eq!(
            socket_url("https://chat.example:8443").as_deref(),
            Some("wss://chat.example:8443/?connectionParams=1")
        );

        for refused in ["http://chat.example", "https://", "https://a/b", "https://u@a", "ws://a"] {
            assert_eq!(socket_url(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_void_request_has_no_input() {
        let parse = |frame: String| serde_json::from_str::<Value>(&frame).unwrap();

        assert!(parse(request(1, "subscription", "a.b", Value::Null))["params"].get("input").is_none());
        assert_eq!(parse(request(1, "query", "a.b", json!({ "x": 1 })))["params"]["input"]["x"], 1);
    }

    #[test]
    fn answers_are_told_apart() {
        assert_eq!(
            answer(r#"{"id":3,"result":{"type":"data","data":{"a":1}}}"#),
            Some((3, Answer::Data(json!({ "a": 1 }))))
        );
        assert_eq!(answer(r#"{"id":3,"result":{"type":"started"}}"#), Some((3, Answer::Notice)));
        assert_eq!(
            answer(r#"{"id":4,"error":{"message":"Slow down","code":-32029}}"#),
            Some((4, Answer::Failed { message: "Slow down".into(), busy: true }))
        );
        assert_eq!(
            answer(r#"{"id":null,"error":{"message":"Invalid authentication token","code":-32001}}"#),
            Some((CONNECTION, Answer::Failed { message: "Invalid authentication token".into(), busy: false }))
        );
        assert_eq!(answer("PING"), None);
    }

    #[test]
    fn a_message_is_read_whole() {
        let read = message(
            &json!({
                "id": 5.0, "channelId": 2, "userId": 9, "content": "<p>hi</p>", "createdAt": 1000,
                "editedAt": 2000, "editable": true, "parentMessageId": null, "replyCount": 2,
                "replyTo": { "id": 1, "userId": 3, "content": "<p>before</p>" },
                "files": [
                    { "name": "a.png", "originalName": "cat.png", "mimeType": "image/png", "size": 10,
                      "_accessToken": "t", "_accessTokenExpiresAt": 5 },
                    { "name": "..", "originalName": "x", "mimeType": "text/html", "size": 1 }
                ],
                "reactions": [
                    { "emoji": "👍", "userId": 1 }, { "emoji": "🎉", "userId": 1 }, { "emoji": "👍", "userId": 2 }
                ]
            }),
            ORIGIN,
        )
        .unwrap();

        assert_eq!((read.id, read.edited, read.parent, read.replies), (5, true, None, 2));
        assert_eq!(read.reply.unwrap().text, "before");
        assert_eq!(read.files.len(), 1, "a name that is not a file is no file");
        assert_eq!(read.files[0].url, "https://chat.example/public/a.png?accessToken=t&expires=5");
        assert_eq!(read.reactions, [("👍".into(), vec![1, 2]), ("🎉".into(), vec![1])]);
    }

    #[test]
    fn a_page_is_oldest_first_with_its_cursor() {
        let entry = |id: i64| json!({ "id": id, "channelId": 1, "createdAt": id * 10 });
        let read = page(
            &json!({ "messages": [entry(3), entry(2)], "nextCursor": { "createdAt": 20, "id": 2 } }),
            ORIGIN,
        );

        assert_eq!(read.messages.iter().map(|m| m.id).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(read.older, Some(Cursor { created: 20, id: 2 }));
        assert_eq!(page(&json!({ "messages": [], "nextCursor": null }), ORIGIN), Page::default());
    }

    #[test]
    fn a_closed_conversation_stays_closed_until_written_in() {
        let read = |closed: Value, last: i64| {
            conversation(&json!({ "channelId": 1, "userId": 2, "closedAt": closed, "lastMessageAt": last }))
        };

        assert!(read(Value::Null, 0).is_some());
        assert!(read(json!(10), 5).is_none());
        assert!(read(json!(10), 11).is_some());
    }

    #[test]
    fn names_are_cleaned() {
        let read = channel(&json!({ "id": 1, "name": "gen\u{202e}eral\n", "type": "TEXT" })).unwrap();

        assert_eq!(read.name, "general");
        assert_eq!(channel(&json!({ "id": 1 })).unwrap().name, "unnamed");
        assert_eq!(channel(&json!({ "name": "x" })), None);
    }
}
