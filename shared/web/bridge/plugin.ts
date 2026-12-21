/**
 * Talking to Shiver's companion plugin from a server's page. The bridge cannot call
 * `executePluginAction` itself (Sharkord reads the plugin id off the calling stack), so requests
 * are posted into the page and the plugin's client bundle relays them to its server actions.
 */

import { toggledBetween } from './mutes';
import { SHIVER_PLUGIN_ID, sharkordStore } from './sharkord';

declare global {
  interface Window {
    /** set by the plugin's client bundle; version 2 relays every write as a server action */
    __SHIVER_PLUGIN__?: { version: number };
  }
}

type PluginResult = { mutedChannels?: number[] } | null;

type PluginResponse = { source?: string; id?: string; ok?: boolean; result?: PluginResult };

const REQUEST = 'shiver-bridge';
const RESPONSE = 'shiver-plugin';
const TIMEOUT_MS = 8000;
/** the relay appears after the client connects, and can be asked once the page has joined */
const WAIT_MS = 30000;
/** this device's own mutes have been merged into the plugin's list once */
const MUTES_ADOPTED = 'shiver-mutes-adopted';

/** Calls a relay action; null when there is no plugin, it fails, or it times out. */
export function callPlugin(action: string, payload?: unknown): Promise<PluginResult> {
  if (!window.__SHIVER_PLUGIN__) return Promise.resolve(null);

  return new Promise((resolve) => {
    const id = `${Date.now()}-${Math.random().toString(36).slice(2)}`;

    const done = (value: PluginResult) => {
      window.removeEventListener('message', onMessage);
      window.clearTimeout(timer);
      resolve(value);
    };

    const onMessage = (event: MessageEvent) => {
      if (event.source !== window || event.origin !== window.location.origin) return;

      const data = event.data as PluginResponse | undefined;

      if (data?.source === RESPONSE && data.id === id) done(data.ok ? (data.result ?? null) : null);
    };

    const timer = window.setTimeout(() => done(null), TIMEOUT_MS);

    window.addEventListener('message', onMessage);
    window.postMessage({ source: REQUEST, id, action, payload }, window.location.origin);
  });
}

let waiting: Promise<boolean> | null = null;

/**
 * Whether the relay can be asked: it is present, and the page has joined its server. A cached plugin
 * bundle can load before the page has signed in, and its server actions then answer "You must be
 * authenticated", which read as no plugin.
 */
const pluginReady = () => !!window.__SHIVER_PLUGIN__ && typeof sharkordStore()?.getState().ownUserId === 'number';

/**
 * Resolves true once the relay can be asked (`pluginReady`), false after `WAIT_MS` without it.
 * Callers waiting at the same time share one wait.
 */
export function waitForPlugin(): Promise<boolean> {
  if (pluginReady()) return Promise.resolve(true);

  waiting ??= new Promise<boolean>((resolve) => {
    const started = Date.now();
    const timer = window.setInterval(() => {
      const present = pluginReady();

      if (present || Date.now() - started > WAIT_MS) {
        window.clearInterval(timer);
        resolve(present);
      }
    }, 500);
  }).finally(() => {
    waiting = null;
  });

  return waiting;
}

const adoptedMutes = () => {
  try {
    return localStorage.getItem(MUTES_ADOPTED) === '1';
  } catch {
    // unknown: re-adopting is the worse failure
    return true;
  }
};

const rememberAdoptedMutes = () => {
  try {
    localStorage.setItem(MUTES_ADOPTED, '1');
  } catch {
    // at worst one more merge next time
  }
};

/**
 * Reconciles mutes with the plugin's copy once connected. The plugin's list is the truth (a union
 * on every connection would make unmutes impossible to propagate), except the first time this
 * device meets the plugin, when its local mutes are merged in and written back once. Returns the
 * list to use, or null without a plugin.
 */
export async function syncMutesWithPlugin(local: number[]): Promise<number[] | null> {
  if (!(await waitForPlugin())) return null;

  const remote = await callPlugin('getMutedChannels');

  if (!remote) return null;

  const theirs = (remote.mutedChannels ?? []).filter((id): id is number => Number.isInteger(id) && id > 0);

  if (adoptedMutes()) return [...theirs].sort((a, b) => a - b);

  const merged = [...new Set([...theirs, ...local])].sort((a, b) => a - b);

  if (merged.length !== theirs.length) await callPlugin('setMutedChannels', { mutedChannels: merged });

  rememberAdoptedMutes();

  return merged;
}

let pushing: Promise<unknown> = Promise.resolve();

/**
 * Makes the change from `before` to `after` in the plugin's list, not the whole of `after`: this page
 * may not have heard of a channel muted on another device, which writing its list back would unmute
 * everywhere. One at a time, since each reads the list first. Returns the list now, or null without
 * a plugin.
 */
export function pushMutesToPlugin(before: ReadonlySet<number>, after: ReadonlySet<number>): Promise<number[] | null> {
  const push = async () => {
    const remote = await callPlugin('getMutedChannels');

    if (!remote) return null;

    const next = new Set(remote.mutedChannels ?? []);

    for (const [channelId, muted] of toggledBetween(before, after)) {
      if (muted) next.add(channelId);
      else next.delete(channelId);
    }

    return (await callPlugin('setMutedChannels', { mutedChannels: [...next] }))?.mutedChannels ?? null;
  };
  const pushed = pushing.then(push);

  pushing = pushed.catch(() => null);

  return pushed;
}

/**
 * Stores this user's unread floor for this server in the plugin, so their devices share one badge
 * (the core reads it back when it connects). Silent without a plugin.
 */
export async function storeReadFloor(floor: Record<string, number>) {
  if (!(await waitForPlugin())) return;

  if ((window.__SHIVER_PLUGIN__?.version ?? 1) >= 2) {
    await callPlugin('setReadFloor', { floor });

    return;
  }

  // version 1 has no action for it: read-modify-write the row, keeping the mute list in it
  const actions = sharkordStore()?.actions;

  if (!actions?.getUserData || !actions.setUserData) return;

  try {
    const stored = (await actions.getUserData(SHIVER_PLUGIN_ID)) ?? {};

    await actions.setUserData(SHIVER_PLUGIN_ID, { ...stored, readFloor: floor });
  } catch {
    // plugin switched off
  }
}
