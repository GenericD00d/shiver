/**
 * What the bridges know about Sharkord's client: its plugin store, the test ids and class
 * combinations they match against, and the small operations both clients perform through it.
 */

import type { NotifyLevel } from '../types';

import { ensureStyle } from './dom';

export type SharkordFile = { name: string; _accessToken?: string; _accessTokenExpiresAt?: number };

export type SharkordChannel = {
  id: number;
  name: string;
  isDm?: boolean;
  categoryId?: number | null;
  /** `TEXT` or `VOICE` */
  type?: string;
};

export type SharkordUser = { id: number; name: string; avatar?: SharkordFile | null; roleIds?: number[] };

export type SharkordRole = { id: number; name: string };

export type SharkordState = {
  channels?: SharkordChannel[];
  users?: SharkordUser[];
  roles?: SharkordRole[];
  ownUserId?: number;
  /** the server's loaded plugins, set in the same step as `ownUserId` when the page joins */
  plugins?: { pluginId: string; version?: string }[];
  selectedChannelId?: number;
  currentVoiceChannelId?: number | null;
};

type SharkordStore = {
  getState: () => SharkordState;
  subscribe?: (listener: () => void) => () => void;
  /** plugin-facing actions; these take the plugin id as an argument, unlike `executePluginAction` */
  actions?: {
    selectChannel?: (channelId: number) => void;
    getUserData?: (pluginId: string) => Promise<Record<string, unknown> | null>;
    setUserData?: (pluginId: string, data: Record<string, unknown>) => Promise<void>;
  };
};

declare global {
  interface Window {
    __SHARKORD_STORE__?: SharkordStore;
  }
}

/* Sharkord's test ids, and class combinations where there is none (attribute selectors, so no
   escaping is needed; nothing else in the client carries the same combination). */
export const SIDEBAR = '[data-testid="left-sidebar"]';
export const CHANNEL_ITEM = '[data-testid="channel-item"]';
export const DM_ITEM = '[data-testid="dm-item"]';
export const DM_TOGGLE = '[data-testid="dm-toggle"]';
const UNREAD_COUNT = '[data-testid="unread-count"]';
export const MESSAGE_ITEM = '[data-testid="message-item"]';
export const COMPOSE_EDITOR = '[data-testid="message-compose-editor"]';
/** where Sharkord portals its full-screen picture */
export const IMAGE_VIEWER = '#imagePortal';
/** Sharkord's "Connection lost" dialog while it retries, over the (blurred, inert) channel */
export const RECONNECTING_OVERLAY = '[role="alertdialog"][aria-live="polite"][class~="backdrop-blur-sm"]';
/** Sharkord's voice-channel chat and thread panels while open (a closed one is `w-0`); from 0.0.34 they cover a narrow page themselves */
export const SIDE_PANEL = '.bg-card[class~="max-lg:absolute"]:not(.w-0)';
/** the same before 0.0.34, which hid them on a narrow page (`installSidePanels` shows them) */
export const OLD_SIDE_PANEL = '.bg-card[class~="hidden"][class~="lg:flex"]:not(.w-0)';
/** below Tailwind's `lg`, where Sharkord hides its top bar and those panels */
export const NARROW = '(width < 64rem)';
export const CONNECT_FORM = '[data-testid="connect-form"]';
export const SERVER_VIEW = '[data-testid="server-view"]';
/** "Disconnect" in the server menu, which asks for confirmation before it ends the session */
export const SERVER_MENU_DISCONNECT = '[data-testid="server-menu-disconnect"]';
/** each message's wrapper */
export const MESSAGE_WRAPPER = '[id^="message-"]';
/** a reaction pill the user is part of (Sharkord marks it with only a 1px border) */
const REACTED_PILL = '[class~="h-9"][class~="border-border"]';
/** a file card: an anchor to the file with its icon, name, size and sometimes a delete button */
export const FILE_CARD = 'a[class~="max-w-sm"][class~="rounded-lg"][class~="border-border"]';

/** The id Shiver's companion plugin installs under (`SHIVER_PLUGIN_ID` in sharkord-client). */
export const SHIVER_PLUGIN_ID = 'shiver';

export const sharkordStore = () => window.__SHARKORD_STORE__;

/**
 * Calls `onChange` with the store's state now and on every change. The store is published by the
 * client's entry point, which may not have run yet, so this polls until it appears.
 */
export function watchStore(onChange: (state: SharkordState) => void) {
  const start = () => {
    const store = sharkordStore();

    if (!store?.subscribe) return false;

    const read = () => {
      try {
        onChange(store.getState());
      } catch {
        // a read during teardown
      }
    };

    store.subscribe(read);
    read();

    return true;
  };

  if (start()) return;

  const timer = window.setInterval(() => {
    if (start()) window.clearInterval(timer);
  }, 500);
}

/* ── reading the store ── */

/** One of this server's DMs, as Shiver lists it. */
export type DmChannel = { channelId: number; name: string; iconUrl: string | null; lastMessageAt: number | null };

/** The other participant of a DM channel, which the server names `DM - <userA>:<userB>`. */
/**
 * The companion plugin as this page sees it: its version, `''` when the server has none, or null
 * before the page has joined, when Sharkord's empty list says nothing yet.
 */
export function shiverPluginState(state: SharkordState | undefined): string | null {
  if (typeof state?.ownUserId !== 'number') return null;

  const plugin = (state.plugins ?? []).find((candidate) => candidate.pluginId === SHIVER_PLUGIN_ID);

  return plugin ? plugin.version || 'unknown' : '';
}

export function dmPartnerId(channel: SharkordChannel, ownUserId: number | undefined) {
  const match = channel.name.match(/^DM - (\d+):(\d+)$/);

  if (!match) return null;

  const [a, b] = [Number(match[1]), Number(match[2])];

  return ownUserId !== undefined && a === ownUserId ? b : a;
}

export function findDmChannelIdByUserName(state: SharkordState, name: string) {
  const user = (state.users ?? []).find((candidate) => candidate.name === name);

  if (!user) return null;

  return (state.channels ?? []).find((channel) => channel.isDm && dmPartnerId(channel, state.ownUserId) === user.id)?.id ?? null;
}

export type NotificationTarget = { channelId: number | null; channelName: string | null; author: string; isDm: boolean };

/** `Author (DM)`: a short marker in brackets, in the client's language (`(MP)`, `（私信）`…) */
const DM_TITLE = /^(.+?) ?[(（]([^()（）\s]{1,8})[)）]$/;
/** `Author in #channel`: one word before the channel, in the client's language (`dans`, `в`, `在`…) */
const CHANNEL_MARK = ' #';
/** `#channel kanalında Author`: the channel first and one word after it (Turkish, from 0.0.30) */
const CHANNEL_FIRST = '#';

/**
 * Who a notification is from and which channel it is for, from its title alone: Sharkord titles
 * them `Author (DM)` or `Author in #channel`, in the client's language from after 0.0.28, so the
 * marker and the word are not read, only where they sit (a language may put the channel first,
 * `#channel kanalında Author`). A name may itself contain ` in #`, so the split taken is the one
 * naming a channel that exists; failing that, a trailing marker makes a DM.
 * Matched by name: `selectedChannelId` is exactly the channel a notification is not for.
 */
export function notificationTarget(title: string, state: SharkordState): NotificationTarget {
  const channels = (state.channels ?? []).filter((channel) => !channel.isDm);
  let first: NotificationTarget | null = null;

  for (let at = title.indexOf(CHANNEL_MARK); at !== -1; at = title.indexOf(CHANNEL_MARK, at + 1)) {
    const head = title.slice(0, at);
    const word = head.lastIndexOf(' ');

    if (word <= 0) continue;

    const author = head.slice(0, word).trim();
    const channelName = title.slice(at + CHANNEL_MARK.length);
    const channel = channels.find((candidate) => candidate.name === channelName);

    if (channel) return { channelId: channel.id, channelName, author, isDm: false };

    first ??= { channelId: null, channelName, author, isDm: false };
  }

  if (title.startsWith(CHANNEL_FIRST)) {
    const rest = title.slice(CHANNEL_FIRST.length);

    for (let at = rest.indexOf(' '); at !== -1; at = rest.indexOf(' ', at + 1)) {
      const tail = rest.slice(at + 1);
      const word = tail.indexOf(' ');

      if (word <= 0) continue;

      const channelName = rest.slice(0, at);
      const author = tail.slice(word + 1).trim();
      const channel = channels.find((candidate) => candidate.name === channelName);

      if (!author) continue;

      if (channel) return { channelId: channel.id, channelName, author, isDm: false };

      first ??= { channelId: null, channelName, author, isDm: false };
    }
  }

  const dm = title.match(DM_TITLE);

  if (dm) {
    const author = (dm[1] ?? '').trim();

    return { channelId: findDmChannelIdByUserName(state, author), channelName: null, author, isDm: true };
  }

  return first ?? { channelId: null, channelName: null, author: title.trim(), isDm: false };
}

/**
 * Who a notification that names its channel is from (Sharkord's desktop api hands over the channel,
 * not the author). For a DM, its other participant; otherwise the longest member name the title
 * starts with, since the title is in the client's own language (`Author in #channel` in English),
 * then the title's own split (`notificationTarget`), then the whole title (a plugin's message).
 */
export function notificationAuthor(title: string, channelId: number, state: SharkordState) {
  const channel = (state.channels ?? []).find((candidate) => candidate.id === channelId);
  const users = state.users ?? [];

  if (channel?.isDm) {
    const partner = dmPartnerId(channel, state.ownUserId);
    const name = users.find((user) => user.id === partner)?.name;

    if (name) return name;
  }

  const named = users
    .map((user) => user.name)
    .filter((name) => name !== '' && title.startsWith(name))
    .sort((a, b) => b.length - a.length)[0];

  return named ?? notificationTarget(title, state).author;
}

/**
 * A public url for one of the server's files, carrying its access token when it has one. A name
 * with an empty or dot segment is refused, since the url would leave `/public/`.
 */
export function fileUrl(origin: string, file: SharkordFile | null | undefined) {
  const segments = file?.name.split('/');

  if (!file || !segments || segments.some((segment) => segment === '' || segment === '.' || segment === '..')) return null;

  try {
    const url = new URL(`/public/${segments.map(encodeURIComponent).join('/')}`, origin);

    if (file._accessToken) {
      url.searchParams.set('accessToken', file._accessToken);

      if (file._accessTokenExpiresAt) url.searchParams.set('expires', String(file._accessTokenExpiresAt));
    }

    return url.toString();
  } catch {
    return null;
  }
}

/**
 * This server's DMs, newest first (by `lastSeen`, per channel), then by name, so the list does not
 * reorder under the pointer. A DM whose partner is not in the store yet is skipped rather than
 * listed under its raw channel name, and one the user closed (`closed`) is left out, as Sharkord's
 * own list does.
 */
export function readDms(
  origin: string,
  state: SharkordState,
  lastSeen: ReadonlyMap<number, number>,
  closed: ReadonlySet<number> = new Set()
): DmChannel[] {
  const users = new Map((state.users ?? []).map((user) => [user.id, user]));
  const list: DmChannel[] = [];

  for (const channel of state.channels ?? []) {
    if (!channel.isDm || closed.has(channel.id)) continue;

    const partner = users.get(dmPartnerId(channel, state.ownUserId) ?? -1);

    if (partner) {
      list.push({ channelId: channel.id, name: partner.name, iconUrl: fileUrl(origin, partner.avatar), lastMessageAt: lastSeen.get(channel.id) ?? null });
    }
  }

  return list.sort((a, b) => (b.lastMessageAt ?? 0) - (a.lastMessageAt ?? 0) || a.name.localeCompare(b.name));
}

/* ── notifications ── */

/** Sharkord's own notification switches (`browser-notifications*` in its local storage). */
const NOTIFY_KEYS = {
  any: 'sharkord-browser-notifications',
  dms: 'sharkord-browser-notifications-for-dms',
  replies: 'sharkord-browser-notifications-for-replies',
  mentionsOnly: 'sharkord-browser-notifications-for-mentions'
} as const;

/**
 * Sharkord's switches for a Shiver notification level. Sharkord checks a DM first, then (when
 * "mentions only" is on) whether the message mentions the user, so it does the exact work here.
 */
export function notificationFlags(level: NotifyLevel): Record<string, string> {
  const on = (value: boolean) => String(value);

  return {
    [NOTIFY_KEYS.any]: on(level !== 'dms'),
    [NOTIFY_KEYS.dms]: 'true',
    [NOTIFY_KEYS.replies]: on(level !== 'dms'),
    [NOTIFY_KEYS.mentionsOnly]: on(level === 'mentions')
  };
}

export const notifyAllows = (level: NotifyLevel, isDm: boolean, mentionsMe: boolean) =>
  level === 'all' || isDm || (level === 'mentions' && mentionsMe);

/* ── reading the page ── */

/**
 * The channel name a sidebar row shows. Not `textContent`, which includes the unread pill
 * ("general3"): the name's own span, else the text minus the trailing count.
 */
export function rowName(row: Element): string {
  const named = row.querySelector<HTMLElement>('span.flex-1, span.truncate');

  if (named) return named.textContent?.trim() ?? '';

  const text = row.textContent?.trim() ?? '';
  const count = row.querySelector(UNREAD_COUNT)?.textContent?.trim() ?? '';

  return (count && text.endsWith(count) ? text.slice(0, -count.length) : text).trim();
}

/** The (non-DM) channel a sidebar row stands for, matched by name since rows carry no id. */
export function channelOfRow(row: Element): SharkordChannel | null {
  const name = rowName(row);
  const channels = sharkordStore()?.getState().channels ?? [];

  return (name && channels.find((channel) => !channel.isDm && channel.name === name)) || null;
}

/**
 * Marks every text channel read by selecting each (Sharkord marks the selected channel read, and a
 * channel with nothing unread costs no request), then returns to the channel the user was on.
 */
export function markAllChannelsRead() {
  const store = sharkordStore();
  const selectChannel = store?.actions?.selectChannel;

  if (!store || !selectChannel) return;

  const { selectedChannelId, channels = [] } = store.getState();

  for (const channel of channels) {
    if (!channel.isDm && channel.type === 'TEXT') selectChannel(channel.id);
  }

  if (typeof selectedChannelId === 'number') selectChannel(selectedChannelId);
}

/** a muted channel's name, as Sharkord dims it in the sidebar: a row's child from 0.0.27, in a `flex-1` wrapper from 0.0.34 */
const MUTED_NAME = '> span[class~="flex-1"][class~="opacity-50"], > div[class~="flex-1"] > span[class~="opacity-50"]';

/**
 * Hides a muted channel's unread pill, which Sharkord keeps showing (Shiver's badges leave muted
 * channels out, so the pill would disagree with them), and tints reaction pills the user is part of
 * in the accent.
 */
export function installMuteStyles() {
  ensureStyle('shiver-mute-style').textContent = `
${CHANNEL_ITEM}:has(${MUTED_NAME}) ${UNREAD_COUNT} { display: none !important; }
${REACTED_PILL} {
  background-color: color-mix(in srgb, var(--primary) 22%, transparent) !important;
  border-color: var(--primary) !important;
}
`;
}

/** Presses Escape in the page, which closes Sharkord's topmost menu or dialog. */
export const pressEscape = () => document.body.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));

/** Closes the topmost of Sharkord's open dialogs (its settings among them) as Escape does; true when one was open. */
export function closeDialog() {
  if (!document.querySelector('[role="dialog"]:not([data-state="closed"])')) return false;

  pressEscape();

  return true;
}

/** The name a DM row shows: its name span (not the avatar's initials fallback span). */
export const dmRowName = (row: HTMLElement) => row.querySelector<HTMLElement>('span.flex-1, span.truncate')?.textContent?.trim() ?? null;

/** Whether a DM row is the conversation with `name`: exactly that name, never a part of another. */
export const isDmRowFor = (row: HTMLElement, name: string) => {
  const named = dmRowName(row);

  // without the name span, any span that is exactly the name
  return named !== null ? named === name : [...row.querySelectorAll('span')].some((span) => span.textContent?.trim() === name);
};
