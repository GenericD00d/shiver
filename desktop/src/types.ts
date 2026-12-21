import type { Folder, MutedChannel, NewAccount, NotifyLevel, ServerCheck, ServerInfo, TrustedLink } from '../../shared/web/types';

import type { ColorPreset, Colors } from '../../shared/web/settings';

export { DEFAULT_ACCENT_COLOR, DEFAULT_COLORS, DEFAULT_RAIL_COLOR, DEFAULT_THEME_COLOR, MAX_SOUND_VOLUME } from '../../shared/web/settings';

export type { ColorPreset, Folder, MutedChannel, NewAccount, NotifyLevel, ServerCheck, ServerInfo, TrustedLink };

export type ServerEntry = {
  id: string;
  origin: string;
  name: string;
  iconUrl: string | null;
  identity: string | null;
  accountLabel: string | null;
  folderId: string | null;
  position: number;
  /** which of its messages notify */
  notify: NotifyLevel;
};

/** `FeedSummary` in feed.rs: sent with every feed change. */
export type FeedSummary = { unread: number; newest: number | null };

/** Where a notification leads in its server's page beyond the channel (`Target` in feed.rs). */
export type NotificationTarget = { messageId: number | null; threadId: number | null; pluginRef: number | null };

export type Notification = {
  id: number;
  entryId: string;
  serverName: string;
  channelId: number | null;
  channelName: string | null;
  author: string;
  body: string;
  iconUrl: string | null;
  isDm: boolean;
  target: NotificationTarget;
  at: number;
  read: boolean;
  /** the version on offer, when this entry is Shiver rather than a server */
  update: string | null;
};

export type DmChannel = {
  channelId: number;
  name: string;
  iconUrl: string | null;
  /** null until Shiver sees a message here: the plugin store exposes channels, not their messages */
  lastMessageAt: number | null;
};

export type DmEntry = {
  entryId: string;
  serverName: string;
  accountLabel: string;
  channel: DmChannel;
};

/** `MenuFacts` in commands.rs: what a server's menu says beyond its entry. */
export type MenuFacts = {
  hasPassword: boolean;
  /** whether Shiver has looked for the companion plugin yet */
  pluginChecked: boolean;
  plugin: string | null;
  tooLarge: boolean;
};

/** What the badge on a server's icon says. */
export type ServerStatus = 'online' | 'connecting' | 'offline';

/** A server's client speaks another version of Sharkord's desktop api, so its desktop features are off. */
export type Mismatch = 'server-outdated' | 'app-outdated';

/** The one call across all servers; controls act on `entryId`, not on the server on screen. */
export type VoiceStatus = {
  entryId: string;
  serverName: string;
  accountLabel: string;
  channelId: number;
  channelName: string | null;
  micMuted: boolean;
  soundMuted: boolean;
  /** Sharkord disables its own mic control while deafened, and Shiver's follows */
  micLocked: boolean;
};

/** The settings: the colours in use (`Colors`, flattened in model.rs too), then the rest. */
export type Settings = Colors & {
  /** colour sets the user saved */
  colorPresets: ColorPreset[];
  notificationSounds: boolean;
  /** a system notification for what reaches the feed while the window is not in front */
  desktopNotifications: boolean;
  /** closing the window hides it to a tray icon */
  closeToTray: boolean;
  /** the system starts Shiver at login */
  startAtLogin: boolean;
  /**
   * How loud Shiver's own ping and each server's own sounds are, as a percentage of what they would
   * otherwise be. Goes past 100: see `sound_volume` in model.rs for why that is possible at all.
   */
  soundVolume: number;
  /** shrink the file card under a picture down to its icon; see `minimise_attachments` in model.rs */
  minimiseAttachments: boolean;
  /** underline misspellings in a server's text boxes; see `spellcheck` in model.rs */
  spellcheck: boolean;
  lastServerId: string | null;
  /** sites whose links open without asking, each from one server's pages */
  trustedLinks: TrustedLink[];
  /** a system-wide shortcut that mutes the microphone, in Tauri's accelerator form */
  muteHotkey: string | null;
  /** how many servers keep a live page rather than a socket; see `pages_kept` in model.rs */
  pagesKept: number;
};

/** Both ends of `pagesKept`. Kept in step with `MIN_PAGES_KEPT` / `MAX_PAGES_KEPT` in model.rs,
 *  which clamps whatever arrives — this pair only decides what the slider will let you ask for. */
export const MIN_PAGES_KEPT = 1;
export const MAX_PAGES_KEPT = 20;
export const DEFAULT_PAGES_KEPT = 3;

export type Registry = {
  servers: ServerEntry[];
  folders: Folder[];
  settings: Settings;
  muted: MutedChannel[];
};
