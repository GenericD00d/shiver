//! One task per server: it holds the only connection, answers commands from the ui and reports what
//! the server says. Whether a server is on screen makes no difference here.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use shiver_core::{
    jwt::{Freshness, freshness},
    limit::Joins,
    login,
};
use tokio::{net::TcpStream, sync::mpsc, time};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, tungstenite::Message as Frame};
use zeroize::Zeroizing;

use crate::{
    proto::{self, Answer, Cursor, Event, Page, Snapshot},
    secrets::{self, Secret, SecretString},
};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const STEP: Duration = Duration::from_secs(20);
/// The server pings every 30 s: silence for this long is a dead connection.
const SILENCE: Duration = Duration::from_secs(75);
/// As the shipping client: a large server's join was measured at 2.6 MB.
const MAX_FRAME: usize = 16 * 1024 * 1024;
/// Requests waiting for an answer; more means the server has stopped answering.
const MAX_PENDING: usize = 256;

/// A conversation: a channel, or a thread in one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Place {
    pub channel: i64,
    pub thread: Option<i64>,
}

#[derive(Debug)]
pub enum Command {
    History { place: Place, before: Option<Cursor> },
    Send { place: Place, html: String, reply_to: Option<i64>, draft: String },
    Edit { message: i64, html: String },
    Delete(i64),
    React { message: i64, emoji: String },
    Read(i64),
    Typing(Place),
    OpenDm(i64),
    Mutes(HashSet<i64>),
    /// connect now rather than when the backoff ends
    Wake,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Connecting,
    Online,
    /// down, and being retried
    Offline(String),
    /// the server will not have this session, and there is nothing to sign in again with
    SignedOut(String),
}

#[derive(Debug)]
pub enum Update {
    Status(Status),
    Joined(Box<Snapshot>),
    Event(Event),
    /// `fresh`: the newest page, which replaces what was there
    History { place: Place, page: Page, fresh: bool },
    HistoryFailed { place: Place, reason: String },
    /// nothing was sent: `draft` goes back in the box
    NotSent { place: Place, draft: String, reason: String },
    DmOpened(i64),
    Refused(String),
}

/// What a request in flight was for.
enum Pending {
    History { place: Place, fresh: bool },
    Send { place: Place, draft: String },
    OpenDm,
    /// worth telling the user if it fails
    Action,
    /// not worth telling anyone
    Quiet,
}

pub struct Account {
    pub entry: String,
    pub origin: String,
    pub identity: Option<String>,
    /// a session just made by the add or sign-in form
    pub session: Option<SecretString>,
}

enum Failure {
    /// try again later
    Down(String),
    /// the session was refused
    Refused(String),
}

impl From<shiver_core::Error> for Failure {
    fn from(error: shiver_core::Error) -> Self {
        match error {
            shiver_core::Error::Refused(reason) => Self::Refused(reason),
            other => Self::Down(other.to_string()),
        }
    }
}

/// 2 s doubling to 2 minutes, with up to a quarter more so a whole rail does not reconnect at once.
/// Quicker than the shipping client's 30 s: this connection is the one on screen.
fn backoff(attempt: u32, key: &str) -> Duration {
    let base = Duration::from_secs(2 << attempt.min(6)).min(Duration::from_secs(120));
    let spread = key.bytes().fold(0u32, |hash, byte| hash.wrapping_mul(31).wrapping_add(byte.into()));

    base + base / 4 * (spread % 100) / 100
}

/// Runs until the ui drops its command sender. `report` is called from this task.
pub async fn run(
    mut account: Account,
    joins: &'static Joins,
    mut commands: mpsc::UnboundedReceiver<Command>,
    report: impl Fn(Update) + Send + Sync,
) {
    let mut failures = 0;
    let mut refusals = 0;

    loop {
        report(Update::Status(Status::Connecting));

        let (reason, retry) = match session(&mut account, refusals > 0).await {
            Err(Failure::Down(reason)) => (reason, true),
            Err(Failure::Refused(reason)) => (reason, false),
            Ok(token) => {
                time::sleep(joins.take(&account.origin).wait).await;

                match connect(&account.origin, &token).await {
                    Err(Failure::Down(reason)) => (reason, true),
                    Err(Failure::Refused(reason)) => {
                        refusals += 1;
                        account.session = None;

                        // once more, with a new session: this one may have been revoked
                        if refusals == 1 {
                            continue;
                        }

                        (reason, false)
                    }
                    Ok((socket, snapshot)) => {
                        (failures, refusals) = (0, 0);
                        report(Update::Joined(Box::new(snapshot)));
                        report(Update::Status(Status::Online));

                        match serve(socket, &account.origin, &mut commands, &report).await {
                            Some(reason) => (reason, true),
                            None => return,
                        }
                    }
                }
            }
        };

        if !retry {
            report(Update::Status(Status::SignedOut(reason)));

            return;
        }

        log::info!("{}: {reason}", account.origin);
        report(Update::Status(Status::Offline(reason)));

        let wait = time::sleep(backoff(failures, &account.entry));

        failures += 1;
        tokio::pin!(wait);

        loop {
            tokio::select! {
                () = &mut wait => break,
                command = commands.recv() => match command {
                    None => return,
                    Some(Command::Wake) => break,
                    Some(command) => offline(command, &report),
                }
            }
        }
    }
}

/// Answers a command that has no connection to go out on.
fn offline(command: Command, report: &impl Fn(Update)) {
    const REASON: &str = "This server is offline at the moment";

    match command {
        Command::Send { place, draft, .. } => {
            report(Update::NotSent { place, draft, reason: REASON.into() });
        }
        Command::History { place, .. } => {
            report(Update::HistoryFailed { place, reason: REASON.into() });
        }
        Command::Edit { .. } | Command::Delete(_) | Command::React { .. } | Command::OpenDm(_) => {
            report(Update::Refused(REASON.into()));
        }
        Command::Read(_) | Command::Typing(_) | Command::Mutes(_) | Command::Wake => {}
    }
}

/// A session to connect with: the one held, the one stored, or a new one from the kept password.
async fn session(account: &mut Account, renew: bool) -> Result<SecretString, Failure> {
    if account.session.is_none() && !renew {
        account.session = secrets::read(Secret::Session, &account.entry).await;
    }

    let state = account.session.as_ref().map(|token| freshness(token));

    if let (Some(token), Some(Freshness::Fresh)) = (&account.session, state) {
        return Ok(token.clone());
    }

    let password = secrets::read(Secret::Password, &account.entry).await;

    if let (Some(identity), Some(password)) = (&account.identity, password) {
        match login::sign_in(&account.origin, identity, &password).await {
            Ok(signed_in) => {
                let token = Zeroizing::new(signed_in.token);

                if let Err(error) =
                    secrets::store(Secret::Session, &account.entry, token.clone()).await
                {
                    log::warn!("a renewed session could not be stored: {error}");
                }

                account.session = Some(token.clone());

                return Ok(token);
            }
            // still good for a while: try again next time
            Err(error) if state == Some(Freshness::Due) => {
                log::warn!("could not renew a session: {error}");
            }
            Err(error) => return Err(error.into()),
        }
    }

    match (&account.session, state) {
        (Some(token), Some(Freshness::Due)) => Ok(token.clone()),
        _ => Err(Failure::Refused("Your session has ended. Sign in again.".into())),
    }
}

/// Connects, authenticates and joins.
async fn connect(origin: &str, token: &str) -> Result<(Socket, Snapshot), Failure> {
    let url = proto::socket_url(origin)
        .ok_or_else(|| Failure::Refused("Shiver only connects over https".into()))?;
    let limits = tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
        max_message_size: Some(MAX_FRAME),
        max_frame_size: Some(MAX_FRAME),
        ..Default::default()
    };
    let (mut socket, _) = time::timeout(
        STEP,
        tokio_tungstenite::connect_async_with_config(&url, Some(limits), false),
    )
    .await
    .map_err(|_| Failure::Down("The server did not answer in time".into()))?
    .map_err(|error| Failure::Down(format!("Could not connect ({error})")))?;

    send(&mut socket, proto::authenticate(token)).await?;

    let hand = ask(&mut socket, 1, "others.handshake", Value::Null).await?;
    let hash = hand
        .get("handshakeHash")
        .and_then(Value::as_str)
        .ok_or_else(|| Failure::Down("That does not look like a Sharkord server".into()))?;
    let joined = ask(&mut socket, 2, "others.joinServer", json!({ "handshakeHash": hash })).await?;
    let mut snapshot = proto::snapshot(&joined, origin)
        .ok_or_else(|| Failure::Down("The server's answer could not be read".into()))?;

    drop(joined);

    if snapshot.plugin {
        let row = ask(&mut socket, 3, "plugins.getUserData", json!({ "pluginId": proto::PLUGIN_ID }));

        match row.await {
            Ok(row) => snapshot.mutes = proto::mutes(&row),
            // the connection is what matters; mutes stay as this device has them
            Err(Failure::Refused(reason)) => log::warn!("{origin}: no plugin row ({reason})"),
            Err(down) => return Err(down),
        }
    }

    for (index, path) in proto::SUBSCRIPTIONS.iter().enumerate() {
        let id = FIRST_SUBSCRIPTION + index as u64;

        send(&mut socket, proto::request(id, "subscription", path, Value::Null)).await?;
    }

    Ok((socket, snapshot))
}

const FIRST_SUBSCRIPTION: u64 = 10;
const FIRST_REQUEST: u64 = 100;

async fn send(socket: &mut Socket, frame: String) -> Result<(), Failure> {
    time::timeout(STEP, socket.send(Frame::Text(frame)))
        .await
        .map_err(|_| Failure::Down("The connection stalled".into()))?
        .map_err(|error| Failure::Down(format!("The connection was lost ({error})")))
}

/// One request while joining, when nothing else is in flight.
async fn ask(socket: &mut Socket, id: u64, path: &str, input: Value) -> Result<Value, Failure> {
    send(socket, proto::request(id, "query", path, input)).await?;

    let wait = async {
        loop {
            match socket.next().await {
                Some(Ok(Frame::Text(text))) if text == "PING" => {
                    send(socket, "PONG".into()).await?;
                }
                Some(Ok(Frame::Text(text))) => match proto::answer(&text) {
                    Some((answered, Answer::Data(data))) if answered == id => return Ok(data),
                    Some((answered, Answer::Failed { message, busy }))
                        if answered == id || answered == proto::CONNECTION =>
                    {
                        return Err(if busy {
                            Failure::Down(message)
                        } else {
                            Failure::Refused(message)
                        });
                    }
                    _ => {}
                },
                Some(Ok(Frame::Close(_))) | None => {
                    return Err(Failure::Down("The server closed the connection".into()));
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => {
                    return Err(Failure::Down(format!("The connection was lost ({error})")));
                }
            }
        }
    };

    time::timeout(STEP, wait)
        .await
        .map_err(|_| Failure::Down("The server did not answer in time".into()))?
}

/// Carries a joined connection until it ends (why), or the ui lets go of it (`None`).
async fn serve(
    socket: Socket,
    origin: &str,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    report: &impl Fn(Update),
) -> Option<String> {
    let (mut write, mut read) = socket.split();
    let mut pending: HashMap<u64, Pending> = HashMap::new();
    let mut next = FIRST_REQUEST;

    loop {
        let out = tokio::select! {
            command = commands.recv() => {
                let Some((method, path, input, kind)) = frame_for(command?) else { continue };

                if pending.len() >= MAX_PENDING {
                    return Some("The server stopped answering".into());
                }

                let frame = proto::request(next, method, path, input);

                pending.insert(next, kind);
                next += 1;

                frame
            }
            frame = time::timeout(SILENCE, read.next()) => match frame {
                Err(_) => return Some("The server went quiet".into()),
                Ok(None | Some(Ok(Frame::Close(_)))) => {
                    return Some("The server closed the connection".into());
                }
                Ok(Some(Err(error))) => return Some(format!("The connection was lost ({error})")),
                Ok(Some(Ok(Frame::Text(text)))) if text == "PING" => "PONG".into(),
                Ok(Some(Ok(Frame::Text(text)))) => {
                    if let Some((id, answer)) = proto::answer(&text) {
                        receive(id, answer, &mut pending, origin, report);
                    }

                    continue;
                }
                Ok(Some(Ok(_))) => continue,
            }
        };

        match time::timeout(STEP, write.send(Frame::Text(out))).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Some(format!("The connection was lost ({error})")),
            Err(_) => return Some("The connection stalled".into()),
        }
    }
}

fn frame_for(command: Command) -> Option<(&'static str, &'static str, Value, Pending)> {
    Some(match command {
        Command::History { place, before } => {
            let (path, mut input) = match place.thread {
                Some(parent) => ("messages.getThread", json!({ "parentMessageId": parent })),
                None => ("messages.get", json!({ "channelId": place.channel })),
            };

            input["limit"] = json!(proto::PAGE);

            if let Some(cursor) = &before {
                input["cursor"] = json!({ "createdAt": cursor.created, "id": cursor.id });
            }

            ("query", path, input, Pending::History { place, fresh: before.is_none() })
        }
        Command::Send { place, html, reply_to, draft } => {
            let mut input = json!({ "channelId": place.channel, "content": html, "files": [] });

            if let Some(parent) = place.thread {
                input["parentMessageId"] = json!(parent);
            }

            if let Some(reply) = reply_to {
                input["replyToMessageId"] = json!(reply);
            }

            ("mutation", "messages.send", input, Pending::Send { place, draft })
        }
        Command::Edit { message, html } => (
            "mutation",
            "messages.edit",
            json!({ "messageId": message, "content": html }),
            Pending::Action,
        ),
        Command::Delete(message) => {
            ("mutation", "messages.delete", json!({ "messageId": message }), Pending::Action)
        }
        Command::React { message, emoji } => (
            "mutation",
            "messages.toggleReaction",
            json!({ "messageId": message, "emoji": emoji }),
            Pending::Action,
        ),
        Command::Read(channel) => {
            ("mutation", "channels.markAsRead", json!({ "channelId": channel }), Pending::Quiet)
        }
        Command::Typing(place) => {
            let mut input = json!({ "channelId": place.channel });

            if let Some(parent) = place.thread {
                input["parentMessageId"] = json!(parent);
            }

            ("mutation", "messages.signalTyping", input, Pending::Quiet)
        }
        Command::OpenDm(user) => {
            ("mutation", "dms.open", json!({ "userId": user }), Pending::OpenDm)
        }
        Command::Mutes(channels) => {
            let mut channels: Vec<i64> = channels.into_iter().collect();

            channels.sort_unstable();

            (
                "mutation",
                "plugins.executeAction",
                json!({
                    "pluginId": proto::PLUGIN_ID,
                    "actionName": "setMutedChannels",
                    "payload": { "mutedChannels": channels },
                }),
                Pending::Action,
            )
        }
        Command::Wake => return None,
    })
}

fn receive(
    id: u64,
    answer: Answer,
    pending: &mut HashMap<u64, Pending>,
    origin: &str,
    report: &impl Fn(Update),
) {
    let Some(asked) = pending.remove(&id) else {
        let path = id
            .checked_sub(FIRST_SUBSCRIPTION)
            .and_then(|index| proto::SUBSCRIPTIONS.get(index as usize));

        match (path, answer) {
            (Some(path), Answer::Data(data)) => {
                if let Some(event) = proto::event(path, &data, origin) {
                    report(Update::Event(event));
                }
            }
            // an older server lacks some; the rest still work
            (Some(path), Answer::Failed { message, .. }) => {
                log::warn!("{origin} refused {path}: {message}");
            }
            _ => {}
        }

        return;
    };

    match (asked, answer) {
        (Pending::History { place, fresh }, Answer::Data(data)) => {
            report(Update::History { place, page: proto::page(&data, origin), fresh });
        }
        (Pending::History { place, .. }, Answer::Failed { message, .. }) => {
            report(Update::HistoryFailed { place, reason: message });
        }
        (Pending::Send { place, draft }, Answer::Failed { message, .. }) => {
            report(Update::NotSent { place, draft, reason: message });
        }
        (Pending::OpenDm, Answer::Data(data)) => {
            if let Some(channel) = data.get("channelId").and_then(Value::as_i64) {
                report(Update::DmOpened(channel));
            }
        }
        (Pending::OpenDm | Pending::Action, Answer::Failed { message, .. }) => {
            report(Update::Refused(message));
        }
        (Pending::Quiet, Answer::Failed { message, .. }) => log::debug!("{origin}: {message}"),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backoff_grows_to_a_ceiling_and_differs_by_server() {
        assert!(backoff(0, "a") >= Duration::from_secs(2));
        assert!(backoff(0, "a") < backoff(1, "a"));
        assert!(backoff(60, "a") <= Duration::from_secs(150));
        assert_ne!(backoff(6, "a"), backoff(6, "b"));
    }

    #[test]
    fn a_thread_is_asked_for_and_answered_as_one() {
        let place = Place { channel: 2, thread: Some(9) };
        let (_, path, input, _) = frame_for(Command::History { place, before: None }).unwrap();

        assert_eq!((path, &input["parentMessageId"]), ("messages.getThread", &json!(9)));

        let send = Command::Send { place, html: "x".into(), reply_to: None, draft: "x".into() };
        let (_, _, input, _) = frame_for(send).unwrap();

        assert_eq!(input["parentMessageId"], 9);
        assert!(input.get("replyToMessageId").is_none());
    }

    #[test]
    fn a_message_typed_offline_comes_back() {
        let told = std::cell::RefCell::new(Vec::new());
        let place = Place { channel: 1, thread: None };

        offline(
            Command::Send { place, html: "<p>x</p>".into(), reply_to: None, draft: "x".into() },
            &|update| told.borrow_mut().push(update),
        );

        assert!(matches!(&told.borrow()[..], [Update::NotSent { draft, .. }] if draft == "x"));
    }
}
