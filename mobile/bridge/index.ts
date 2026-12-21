/**
 * The Shiver bridge (mobile): evaluated in a Sharkord page once it has loaded. It is handed this
 * entry's own config and nothing about the user's other servers. The page has no IPC: back and a
 * swipe past the drawer ask for the rail with a navigation the core turns into the rail drawn over
 * this page (`home.ts`), and the core polls the hooks in `types.ts`. The session was served from memory since document start (`document-start.ts`).
 */

import { closeOpenMenu } from '../../shared/web/bridge/channel-menu';
import { createDisconnectWatch, watchDisconnectChoice } from '../../shared/web/bridge/disconnect';
import { defineHook, isTopFrame } from '../../shared/web/bridge/dom';
import {
  closeSidePanel,
  installAttachmentCards,
  installComposerWrap,
  installSidePanels,
  installSoundVolume,
  installVoiceColors
} from '../../shared/web/bridge/features';
import { closedDms } from '../../shared/web/bridge/messages';
import { seedSharkordMutes, watchSharkordMutes } from '../../shared/web/bridge/mutes';
import { callPlugin, pushMutesToPlugin, storeReadFloor, syncMutesWithPlugin, waitForPlugin } from '../../shared/web/bridge/plugin';
import {
  CONNECT_FORM,
  installMuteStyles,
  markAllChannelsRead,
  readDms,
  SERVER_VIEW,
  sharkordStore,
  shiverPluginState
} from '../../shared/web/bridge/sharkord';
import { applyPageTheme } from '../../shared/web/bridge/theme';
import { installUnreadBadges } from '../../shared/web/bridge/unread';
import { installSessionShim, takeSeedFromLocation } from '../../shared/web/session';
import { installEditInComposer } from './edit';
import { installRailSwipe, openRail, setHome } from './home';
import { installAutoReconnect, installQuietReconnect } from './reconnect';
import { installReactionNames } from './reactions';
import {
  installLongPress,
  installReturnMakesALine,
  installTouchStyles,
  openConversation
} from './touch';
import { installImageZoom } from './zoom';
import type { ShiverConfig } from './types';

function install(shiver: ShiverConfig) {
  // Android can report one load twice; everything here is per document
  if (window.__SHIVER_MOBILE_INSTALLED__) return;

  defineHook('__SHIVER_MOBILE_INSTALLED__', true);

  seedSession(shiver.session);
  setHome(shiver.home);

  applyPageTheme(shiver.theme);
  defineHook('__SHIVER_SET_THEME__', applyPageTheme);
  installMuteStyles();
  installTouchStyles();
  installSoundVolume(shiver.soundVolume);
  installAttachmentCards(shiver.minimiseAttachments);
  installVoiceColors();
  installSidePanels();
  installComposerWrap();
  installReactionNames();
  installImageZoom();
  installReturnMakesALine();
  installEditInComposer();
  installAutoReconnect(shiver.session, shiver.entryId, installDisconnectReport());
  installQuietReconnect();

  let muted: ReadonlySet<number> = new Set(shiver.muted);
  const mutesChanged = installUnreadBadges(() => muted);
  const setMuted = (next: Iterable<number>) => {
    muted = new Set(next);
    seedSharkordMutes(muted);
    mutesChanged();
  };

  defineHook('__SHIVER_MUTED__', () => [...muted]);
  // the plugin's list, as the core's own connection found it: the core reads this page's list back,
  // which would otherwise undo what was muted on another device since the page loaded
  defineHook('__SHIVER_SET_MUTED__', (next) => setMuted(next));
  installDmList(shiver.origin);
  installLongPress();

  // Sharkord's mute is the face of Shiver's: a toggle there changes Shiver's list, which the core polls
  watchSharkordMutes((channelId, isMuted) => {
    const before = muted;
    const after = new Set(before);

    if (isMuted) after.add(channelId);
    else after.delete(channelId);

    setMuted(after);
    void pushMutesToPlugin(before, after).then((stored) => stored && setMuted(stored));
  });
  seedSharkordMutes(muted);

  void syncMutesWithPlugin([...muted]).then((merged) => {
    if (merged) setMuted(merged);
  });

  const { pushEndpoint, retiredPushEndpoints } = shiver;
  // endpoints the plugin confirmed clearing, until the core reads them: only those are forgotten
  const cleared: string[] = [];

  defineHook('__SHIVER_CLEARED__', () => cleared.splice(0));
  // whether this server has the companion plugin, which push needs: read with the mutes
  defineHook('__SHIVER_PLUGIN_STATE__', () => shiverPluginState(sharkordStore()?.getState()));

  if (pushEndpoint || retiredPushEndpoints.length) {
    void waitForPlugin().then((present) => {
      if (!present) return;

      // the plugin checks the endpoint before storing it against this user
      if (pushEndpoint) void callPlugin('setPushEndpoint', { endpoint: pushEndpoint });

      for (const endpoint of retiredPushEndpoints) {
        void callPlugin('clearPushEndpoint', { endpoint }).then((result) => {
          if (result) cleared.push(endpoint);
        });
      }
    });
  }

  // arriving at a server is what moves its shared unread floor
  if (shiver.readFloor) void storeReadFloor(shiver.readFloor);

  defineHook('__SHIVER_BACK__', () => closeOpenMenu() || closeSidePanel() || openRail());
  installRailSwipe();

  if (shiver.openDmUser) openConversation(shiver.openDmUser);

  // "Mark all as read" from this server's rail menu
  defineHook('__SHIVER_MARK_ALL_READ__', markAllChannelsRead);

  // chosen in Shiver's DM list over this page, which stays loaded
  defineHook('__SHIVER_OPEN_DM__', (userName) => {
    if (typeof userName === 'string' && userName) openConversation(userName);
  });
}

/**
 * The user's own Disconnect, told apart from a refused session as on the desktop
 * (`shared/web/bridge/disconnect.ts`). The core reads `__SHIVER_DISCONNECTED__` and
 * `__SHIVER_SIGNED_IN__` with the mutes and keeps the entry signed out until the user signs in
 * again; the returned check keeps the page's own reconnect from signing it back in meanwhile.
 */
function installDisconnectReport() {
  const watch = createDisconnectWatch();
  let disconnected = false;

  watchDisconnectChoice(watch.chosen);

  const signedIn = () => typeof sharkordStore()?.getState()?.ownUserId === 'number' && document.querySelector(SERVER_VIEW) !== null;
  const stayOut = () => {
    if (watch.take(document.querySelector(CONNECT_FORM) !== null)) disconnected = true;
    // signing in on the page again is the user's answer
    if (disconnected && signedIn()) disconnected = false;

    return disconnected || watch.pending();
  };

  defineHook('__SHIVER_DISCONNECTED__', () => stayOut() && disconnected);
  defineHook('__SHIVER_SIGNED_IN__', signedIn);

  return stayOut;
}

/**
 * This server's conversations, for Shiver's inbox, which otherwise knows them only from the core's
 * own connection: there is none while this page is up, and none at all to a server without a
 * stored session. Read by the core with the mutes; handed over only when they changed, and only
 * once the page has joined (before that the store is empty, which is not "no conversations"). Their
 * times come separately, from `document-start.ts`.
 */
function installDmList(origin: string) {
  let reported = '';

  defineHook('__SHIVER_DMS__', () => {
    const state = sharkordStore()?.getState();

    if (typeof state?.ownUserId !== 'number') return null;

    const list = readDms(origin, state, new Map(), closedDms()).map(({ channelId, name, iconUrl }) => ({ channelId, name, iconUrl }));
    // avatar urls carry expiring tokens, so they are left out of the comparison
    const signature = JSON.stringify(list.map(({ channelId, name }) => [channelId, name]));

    if (signature === reported) return null;

    reported = signature;

    return list;
  });
}

/**
 * Makes sure the session is served from memory. Normally the document-start script already did
 * that from the URL fragment; on a WebView without document-start scripts (or after a reload that
 * dropped the fragment) the fragment is stripped here and the shim installed late, which still
 * beats Sharkord's auto-login (it waits for plugins to load). A shim that stepped aside (token
 * refused, or the user signed in themselves) is left alone.
 */
function seedSession(session: string | null) {
  takeSeedFromLocation();

  if (session && !window.__SHIVER_SESSION_SHIM__) installSessionShim(session);
}

// read and removed from the page at once; only the top frame installs
const config = window.__SHIVER__;

delete window.__SHIVER__;

if (config && isTopFrame()) {
  try {
    install(config);
  } catch (error) {
    console.error('[shiver] bridge failed to install', error);
  }
}
