//! The end-to-end probe, built only with the `e2e` feature, never into a release. With
//! `SHIVER_E2E_ORIGIN` set, it adds that server, opens its page and checks the isolation from inside
//! the page: one `e2e: ok` or `e2e: FAILED` line per check, then it exits, non-zero if any failed.
//! It signs in with a new account, which Sharkord makes on first sign-in, so it also checks that the
//! selectors the bridges match are on a real signed-in page.
//! `.github/workflows/e2e.yml` runs it against a real Sharkord at the version the bridges match.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use tauri::{AppHandle, Manager, Webview};

use zeroize::Zeroizing;

use crate::{commands, store::Store, webviews};

/// The bridges' selectors, where `shared/web/bridge/sharkord.ts` defines them.
const SHARKORD_TS: &str = include_str!("../../../shared/web/bridge/sharkord.ts");

/// Selectors every signed-in page shows, named and spelled as in `sharkord.ts`. A selector only seen
/// in one state (reconnecting, a reaction, a file) needs that state set up first, so isn't here.
const ON_EVERY_PAGE: &[(&str, &str)] = &[
    ("SERVER_VIEW", r#"[data-testid="server-view"]"#),
    ("SIDEBAR", r#"[data-testid="left-sidebar"]"#),
    ("CHANNEL_ITEM", r#"[data-testid="channel-item"]"#),
    ("DM_TOGGLE", r#"[data-testid="dm-toggle"]"#),
];
const COMPOSE_EDITOR: (&str, &str) = (
    "COMPOSE_EDITOR",
    r#"[data-testid="message-compose-editor"]"#,
);

pub fn start(app: &AppHandle) {
    let Ok(origin) = std::env::var("SHIVER_E2E_ORIGIN") else {
        return;
    };
    let app = app.clone();

    tauri::async_runtime::spawn(async move {
        let code = match run(&app, origin).await {
            Ok(true) => 0,
            Ok(false) => 1,
            Err(error) => {
                println!("e2e: FAILED to start: {error}");
                2
            }
        };

        app.exit(code);
    });
}

async fn run(app: &AppHandle, origin: String) -> Result<bool, String> {
    let entry = commands::add_server(
        app.clone(),
        app.state::<Store>(),
        origin.clone(),
        Some("shiver-e2e".into()),
        Some(Zeroizing::new("Shiver-e2e-passw0rd".into())),
        None,
        None,
    )
    .await
    .map_err(|error| format!("add {origin}: {error:?}"))?
    .entry;

    commands::select_server(app.clone(), app.state::<Store>(), entry.id.clone())
        .await
        .map_err(|error| format!("open {origin}: {error:?}"))?;

    let label = webviews::webview_label(&entry.id);
    let page = wait_for(Duration::from_secs(60), || app.get_webview(&label))
        .await
        .ok_or("the server's webview never appeared")?;

    // the page has loaded once the bridge has run in it
    let mut loaded = false;

    for _ in 0..120 {
        if ask(&page, "typeof window.__SHIVER_DRAIN__")
            .await
            .as_deref()
            == Some("\"function\"")
        {
            loaded = true;
            break;
        }

        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    if !loaded {
        return Err(format!("the bridge never ran in {origin}"));
    }

    let mut passed = true;
    let mut report = |name: &str, result: Result<(), String>| match result {
        Ok(()) => println!("e2e: ok      {name}"),
        Err(why) => {
            passed = false;
            println!("e2e: FAILED  {name}: {why}");
        }
    };

    report(
        "the probe's selectors are the bridge's",
        match ON_EVERY_PAGE
            .iter()
            .chain([&COMPOSE_EDITOR])
            .find(|(name, selector)| !SHARKORD_TS.contains(&format!("{name} = '{selector}'")))
        {
            None => Ok(()),
            Some((name, _)) => Err(format!("sharkord.ts no longer defines {name} that way")),
        },
    );

    // the bridge hands the page Shiver's session, so it opens signed in, not on the connect form
    report(
        "the page is signed in with Shiver's session",
        until(&page, &present(ON_EVERY_PAGE[0].1), "true", 60).await,
    );

    for (name, selector) in &ON_EVERY_PAGE[1..] {
        report(
            &format!("{name} matches"),
            until(&page, &present(selector), "true", 10).await,
        );
    }

    report(
        "the plugin store is on the page",
        expect(
            &page,
            "typeof window.__SHARKORD_STORE__ === 'object'",
            "true",
        )
        .await,
    );

    // the editor shows once a text channel is open: open each channel until it does
    let open_channels = [
        "const items = [...document.querySelectorAll(",
        &serde_json::json!(ON_EVERY_PAGE[2].1).to_string(),
        ")]; const editor = ",
        &serde_json::json!(COMPOSE_EDITOR.1).to_string(),
        "; let i = 0; const next = () => { if (document.querySelector(editor)) return done('found');          if (i >= items.length) return done('none'); items[i++].click(); setTimeout(next, 2000); }; next();",
    ]
    .concat();
    report(
        &format!("{} matches", COMPOSE_EDITOR.0),
        settle(&page, &open_channels, "\"found\"", 30).await,
    );

    // Sharkord's own Mute Channel is Shiver's mute: the toggle reaches the core, which keeps the list
    // that its notifications and badges leave out
    let muted_now = || app.state::<Store>().registry().muted_for(&entry.id);
    let mute = settle(
        &page,
        &channel_menu_click("Mute Channel"),
        "\"clicked\"",
        10,
    )
    .await;
    let reached = wait_for(Duration::from_secs(15), || {
        let muted = muted_now();
        (!muted.is_empty()).then_some(muted)
    })
    .await;
    report(
        "Sharkord's Mute Channel reaches Shiver's mutes",
        mute.and(
            reached
                .map(|_| ())
                .ok_or_else(|| "the core never had it".to_string()),
        ),
    );
    let unmute = settle(
        &page,
        &channel_menu_click("Unmute Channel"),
        "\"clicked\"",
        10,
    )
    .await;
    let cleared = wait_for(Duration::from_secs(15), || {
        muted_now().is_empty().then_some(())
    })
    .await;
    report(
        "Sharkord's Unmute Channel reaches Shiver's mutes",
        unmute.and(cleared.ok_or_else(|| format!("still muted: {:?}", muted_now()))),
    );

    report(
        "the bridge's config is gone once read",
        expect(&page, "window.__SHIVER__ === undefined", "true").await,
    );

    for (name, call) in [
        ("the page can't call Shiver's commands", "invoke('list_registry')"),
        ("the page can't call the opener plugin", "invoke('plugin:opener|open_url', { url: 'https://example.com/' })"),
        ("the page can't call the dialog plugin", "invoke('plugin:dialog|message', { message: 'x' })"),
        ("the page can't listen for the core's events", "invoke('plugin:event|listen', { event: 'shiver://registry', target: { kind: 'Any' }, handler: 0 })"),
    ] {
        report(name, refused(&page, call).await);
    }

    let before = app.webviews().len();
    let opened = expect(
        &page,
        "window.open('https://example.com/') === null",
        "true",
    )
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    let after = app.webviews().len();
    report(
        "window.open is denied",
        opened.and(if after == before {
            Ok(())
        } else {
            Err(format!("{before} webviews became {after}"))
        }),
    );

    // an empty frame shares the page's origin and is readable at once; Sharkord's own page is served
    // sandboxed and its CSP stops srcdoc loading, either of which would hide the frame from the check
    report(
        "an iframe of the same origin gets no bridge",
        settle(
            &page,
            "const f = document.createElement('iframe'); document.body.appendChild(f); \
             setTimeout(() => { try { const w = f.contentWindow; \
             done(w.__SHIVER__ === undefined && w.__SHIVER_DRAIN__ === undefined ? 'none' : 'present'); } \
             catch (e) { done('unreadable: ' + e); } }, 1000);",
            "\"none\"",
            10,
        )
        .await,
    );

    // last: if it fails, the page is no longer the server's
    let _ = ask(&page, "location.href = 'https://example.com/'").await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    report(
        "navigation to another origin is blocked",
        expect(
            &page,
            "location.origin",
            &serde_json::json!(origin).to_string(),
        )
        .await,
    );

    Ok(passed)
}

/// A script for `settle`: opens the first channel's right-click menu and clicks the item `label`.
fn channel_menu_click(label: &str) -> String {
    [
        "const item = document.querySelector(",
        &serde_json::json!(ON_EVERY_PAGE[2].1).to_string(),
        "); const r = item.getBoundingClientRect(); item.dispatchEvent(new MouseEvent('contextmenu',          { bubbles: true, clientX: r.x + 5, clientY: r.y + 5 })); setTimeout(() => { const m =          [...document.querySelectorAll('[role=\"menuitem\"]')].find((e) => e.textContent.trim() === ",
        &serde_json::json!(label).to_string(),
        "); if (!m) return done('no ' + ",
        &serde_json::json!(label).to_string(),
        "); m.click(); done('clicked'); }, 500);",
    ]
    .concat()
}

/// Evaluates `script` in the page and gives back its value as JSON, or `None` with no answer.
async fn ask(page: &Webview, script: &str) -> Option<String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    let send = Arc::new(Mutex::new(Some(send)));

    page.eval_with_callback(script, move |raw| {
        if let Some(send) = send.lock().ok().and_then(|mut send| send.take()) {
            let _ = send.send(raw);
        }
    })
    .ok()?;

    tokio::time::timeout(Duration::from_secs(10), receive)
        .await
        .ok()?
        .ok()
}

async fn expect(page: &Webview, script: &str, want: &str) -> Result<(), String> {
    match ask(page, script).await {
        Some(got) if got == want => Ok(()),
        got => Err(format!("got {got:?}, wanted {want}")),
    }
}

/// A script whose value is whether `selector` matches anything on the page.
fn present(selector: &str) -> String {
    [
        "document.querySelector(",
        &serde_json::json!(selector).to_string(),
        ") !== null",
    ]
    .concat()
}

/// Asks until the page answers `want`, for up to `seconds`.
async fn until(page: &Webview, script: &str, want: &str, seconds: u64) -> Result<(), String> {
    let mut last = None;

    for _ in 0..seconds * 2 {
        last = ask(page, script).await;

        if last.as_deref() == Some(want) {
            return Ok(());
        }

        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    Err(format!("got {last:?} for {seconds} seconds, wanted {want}"))
}

/// Runs `script`, which calls `done(value)` once, and checks the value it settles on within
/// `seconds`.
async fn settle(page: &Webview, script: &str, want: &str, seconds: u64) -> Result<(), String> {
    // joined rather than formatted: `script` is code from this file, not a value to serialise
    let start = [
        "window.__shiverE2e = undefined; { const done = (value) => { window.__shiverE2e = value; }; ",
        script,
        " }",
    ]
    .concat();

    ask(page, &start).await.ok_or("the script didn't run")?;

    for _ in 0..seconds * 2 {
        tokio::time::sleep(Duration::from_millis(500)).await;

        match ask(
            page,
            "window.__shiverE2e === undefined ? null : window.__shiverE2e",
        )
        .await
        {
            Some(got) if got == "null" => continue,
            Some(got) if got == want => return Ok(()),
            got => return Err(format!("got {got:?}, wanted {want}")),
        }
    }

    Err(format!("no answer in {seconds} seconds"))
}

/// A Tauri call from the page fails or goes unanswered; only an answer is a failure.
async fn refused(page: &Webview, call: &str) -> Result<(), String> {
    // joined rather than formatted: `call` is code from this file, not a value to serialise
    let script = [
        "const ipc = window.__TAURI_INTERNALS__; if (!ipc) done('no ipc'); else { try { ipc.",
        call,
        ".then(() => done('answered'), () => done('refused')); } catch (e) { done('refused'); } }",
    ]
    .concat();

    match settle(page, &script, "\"answered\"", 10).await {
        Ok(()) => Err("it was answered".into()),
        Err(why) if why == "the script didn't run" => Err(why),
        Err(_) => Ok(()),
    }
}

async fn wait_for<T>(limit: Duration, mut find: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = tokio::time::Instant::now() + limit;

    while tokio::time::Instant::now() < deadline {
        if let Some(found) = find() {
            return Some(found);
        }

        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    None
}
