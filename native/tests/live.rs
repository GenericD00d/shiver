//! Two people on a real Sharkord, through the same connection code the app uses.
//!
//! Skipped unless `SHIVER_LIVE_ORIGIN` names an https Sharkord that lets new users in:
//!
//! ```bash
//! SSL_CERT_FILE=ca.pem SHIVER_LIVE_ORIGIN=https://localhost:8443 cargo test --test live
//! ```

use std::{collections::HashSet, sync::LazyLock, time::Duration};

use shiver_core::{limit::Joins, login};
use shiver_native::{
    html::compose,
    net::{self, Account, Command, Place, Status, Update},
    proto::{Event, Snapshot},
};
use tokio::{sync::mpsc, time::timeout};
use zeroize::Zeroizing;

static JOINS: LazyLock<Joins> = LazyLock::new(Joins::default);

struct Person {
    commands: mpsc::UnboundedSender<Command>,
    updates: mpsc::UnboundedReceiver<Update>,
    now: Snapshot,
}

impl Person {
    async fn arrive(origin: &str, name: &str) -> Self {
        let session = login::sign_in(origin, name, "correct horse battery").await.unwrap().token;
        let (commands, receive) = mpsc::unbounded_channel();
        let (send, updates) = mpsc::unbounded_channel();
        let account = Account {
            entry: name.into(),
            origin: origin.into(),
            identity: None,
            session: Some(Zeroizing::new(session)),
        };

        tokio::spawn(net::run(account, &JOINS, receive, move |update| {
            let _ = send.send(update);
        }));

        let mut person = Self { commands, updates, now: Snapshot::default() };

        person.now = person
            .until("a join", |update| match update {
                Update::Joined(now) => Some(*now),
                _ => None,
            })
            .await;
        person
            .until("online", |update| matches!(update, Update::Status(Status::Online)).then_some(()))
            .await;

        person
    }

    fn say(&self, command: Command) {
        self.commands.send(command).unwrap();
    }

    async fn until<T>(&mut self, what: &str, mut found: impl FnMut(Update) -> Option<T>) -> T {
        let wait = async {
            loop {
                let update = self.updates.recv().await.expect("the connection is there");

                if let Update::Refused(reason) | Update::NotSent { reason, .. } = &update {
                    println!("refused: {reason}");
                }

                if let Some(value) = found(update) {
                    return value;
                }
            }
        };

        timeout(Duration::from_secs(15), wait).await.unwrap_or_else(|_| panic!("no {what}"))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_people_talk() {
    let Ok(origin) = std::env::var("SHIVER_LIVE_ORIGIN") else {
        eprintln!("skipped: SHIVER_LIVE_ORIGIN is not set");

        return;
    };
    let run = uuid::Uuid::new_v4().simple().to_string()[..8].to_string();
    // reacting needs a permission new members lack: an owner has it
    let owner = std::env::var("SHIVER_LIVE_OWNER").ok();
    let can_react = owner.is_some();
    let (ana_name, ben_name) = (owner.unwrap_or(format!("ana{run}")), format!("ben{run}"));
    let (mut ana, mut ben) =
        tokio::join!(Person::arrive(&origin, &ana_name), Person::arrive(&origin, &ben_name));
    let channel = ana
        .now
        .channels
        .values()
        .find(|channel| !channel.voice && !channel.dm)
        .expect("a new server has a text channel")
        .id;
    let place = Place { channel, thread: None };
    // subscriptions are sent just after the join; a round trip later they are in place
    for person in [&mut ana, &mut ben] {
        person.say(Command::History { place, before: None });
        person
            .until("history", |update| matches!(update, Update::History { .. }).then_some(()))
            .await;
    }

    // an account's name is not what it signs in with
    let ben_shown = ben.now.users[&ben.now.me].name.clone();
    let named = [(ben.now.me, ben_shown.as_str())];
    let text = format!("hello @{ben_shown}, **bold** & `x < y` https://sharkord.com/?a=1&b=2");

    ana.say(Command::Typing(place));
    let typist = ana.now.me;
    ben.until("typing", |update| {
        matches!(update, Update::Event(Event::Typing { user, .. }) if user == typist).then_some(())
    })
    .await;

    ana.say(Command::Send { place, html: compose(&text, &named), reply_to: None, draft: text.clone() });

    let posted = ben
        .until("message", |update| match update {
            Update::Event(Event::Posted(message)) => Some(message),
            _ => None,
        })
        .await;

    assert_eq!(posted.body.source(), text, "the server's sanitiser keeps what compose writes");
    assert_eq!(posted.body.mentions.users, [ben.now.me]);
    ben.until("unread", |update| {
        matches!(update, Update::Event(Event::UnreadBy { delta: 1, .. })).then_some(())
    })
    .await;
    ben.say(Command::Read(channel));
    ben.until("read", |update| {
        matches!(update, Update::Event(Event::Unread { count: 0, .. })).then_some(())
    })
    .await;

    let changed = |update| match update {
        Update::Event(Event::Changed(message)) => Some(message),
        _ => None,
    };

    if can_react {
        // Sharkord keeps a reaction as its shortcode
        ana.say(Command::React { message: posted.id, emoji: "+1".into() });
        let reacted = ana.until("reaction", |update| changed(update).filter(|m| !m.reactions.is_empty()));

        assert_eq!(reacted.await.reactions, [("+1".to_string(), vec![ana.now.me])]);
    }

    ana.say(Command::Edit { message: posted.id, html: compose("edited", &[]) });
    ana.until("edit", |update| changed(update).filter(|message| message.edited)).await;

    // a thread, and a reply
    let thread = Place { channel, thread: Some(posted.id) };

    ben.say(Command::Send { place: thread, html: compose("in a thread", &[]), reply_to: None, draft: String::new() });
    ana.until("reply count", |update| {
        matches!(update, Update::Event(Event::Replies { count: 1, .. })).then_some(())
    })
    .await;
    ana.say(Command::History { place: thread, before: None });
    let page = ana
        .until("thread", |update| match update {
            Update::History { place, page, .. } if place == thread => Some(page),
            _ => None,
        })
        .await;
    assert_eq!(page.messages.len(), 1);

    ben.say(Command::Send { place, html: compose("yes", &[]), reply_to: Some(posted.id), draft: String::new() });
    let reply = ana
        .until("reply", |update| match update {
            Update::Event(Event::Posted(message)) if message.parent.is_none() => message.reply,
            _ => None,
        })
        .await;
    assert_eq!(reply.text, "edited");

    // history goes back a page at a time, where there is that much
    ben.say(Command::History { place, before: None });
    let newest = ben
        .until("first page", |update| match update {
            Update::History { page, .. } => Some(page),
            _ => None,
        })
        .await;

    if let Some(older) = newest.older {
        ben.say(Command::History { place, before: Some(older) });
        let page = ben
            .until("older page", |update| match update {
                Update::History { page, fresh: false, .. } => Some(page),
                _ => None,
            })
            .await;
        assert!(page.messages.iter().all(|old| newest.messages.iter().all(|new| new.id != old.id)));
    }

    // a conversation between the two
    ana.say(Command::OpenDm(ben.now.me));
    let dm = ana
        .until("dm", |update| match update {
            Update::DmOpened(channel) => Some(channel),
            _ => None,
        })
        .await;
    ana.say(Command::Send {
        place: Place { channel: dm, thread: None },
        html: compose("psst", &[]),
        reply_to: None,
        draft: String::new(),
    });
    // Sharkord does not announce the conversation to ben: its message is all there is (state.rs)
    ben.until("direct message", |update| {
        matches!(update, Update::Event(Event::Posted(it)) if it.channel == dm).then_some(())
    })
    .await;

    // what someone else wrote is not ours to delete, and the server says so
    ben.say(Command::Delete(posted.id));
    ben.until("refusal", |update| matches!(update, Update::Refused(_)).then_some(())).await;
    ana.say(Command::Delete(posted.id));
    ben.until("deletion", |update| {
        matches!(update, Update::Event(Event::Deleted { message, .. }) if message == posted.id)
            .then_some(())
    })
    .await;

    // a mute reaches the user's other devices through the companion plugin, or is refused aloud
    ana.say(Command::Mutes(HashSet::from([channel])));

    if ana.now.plugin {
        tokio::time::sleep(Duration::from_secs(1)).await;

        let again = Person::arrive(&origin, &ana_name).await;

        assert_eq!(again.now.mutes, Some(HashSet::from([channel])));
        again.say(Command::Mutes(HashSet::new()));
        tokio::time::sleep(Duration::from_secs(1)).await;
    } else {
        ana.until("plugin refusal", |update| matches!(update, Update::Refused(_)).then_some(()))
            .await;
    }
}

/// SECURITY: a session the server will not have ends signed out, not in a loop of retries.
#[tokio::test(flavor = "multi_thread")]
async fn a_bad_session_is_signed_out() {
    let Ok(origin) = std::env::var("SHIVER_LIVE_ORIGIN") else {
        return;
    };
    let (_commands, receive) = mpsc::unbounded_channel();
    let (send, mut updates) = mpsc::unbounded_channel();
    // well formed and not expired, so only the server can tell it is not its own
    let forged = "e30.eyJleHAiOjk5OTk5OTk5OTl9.c2ln";

    tokio::spawn(net::run(
        Account {
            entry: "forged".into(),
            origin,
            identity: None,
            session: Some(Zeroizing::new(forged.into())),
        },
        &JOINS,
        receive,
        move |update| {
            let _ = send.send(update);
        },
    ));

    let ended = timeout(Duration::from_secs(20), async {
        loop {
            if let Some(Update::Status(Status::SignedOut(reason))) = updates.recv().await {
                return reason;
            }
        }
    })
    .await;

    assert!(ended.is_ok());
}
