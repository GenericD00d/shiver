import { invoke } from '@tauri-apps/api/core';

import type {
  DmEntry,
  FeedSummary,
  Folder,
  MenuFacts,
  Notification,
  NotificationTarget,
  NotifyLevel,
  Registry,
  NewAccount,
  ServerCheck,
  ServerEntry,
  Settings,
  VoiceStatus
} from './types';

import type { MenuEntry } from '../../shared/web/menus';

export { errorMessage } from '../../shared/web/errors';

/**
 * Every call into the rust core. The core owns the server list, the webviews and the credential
 * store, so the shell never touches a server's origin directly.
 */
export const api = {
  listRegistry: () => invoke<Registry>('list_registry'),

  /** looks a server up and, when credentials are given, says whether it has the Shiver plugin */
  checkServer: (origin: string, identity: string | null, password: string | null) =>
    invoke<ServerCheck>('check_server', { origin, identity, password }),

  /**
   * Signs in first when given credentials. The session is kept either way; `rememberPassword` keeps
   * the password too, which is what lets Shiver sign in again once the week-long session runs out.
   */
  addServer: (
    origin: string,
    identity: string | undefined,
    password: string | undefined,
    accountLabel: string | undefined,
    rememberPassword: boolean
  ) =>
    invoke<ServerEntry & NewAccount>('add_server', {
      origin,
      identity: identity || null,
      password: password || null,
      accountLabel: accountLabel || null,
      rememberPassword
    }),

  /** answers a new account's recovery code */
  signInServer: (id: string, identity: string, password: string, rememberPassword = false) =>
    invoke<string | null>('sign_in_server', { id, identity, password, rememberPassword }),

  /** drops the session and the password, and leaves the server asking who you are */
  logOutServer: (id: string) => invoke<void>('log_out_server', { id }),

  listNotifications: () => invoke<Notification[]>('list_notifications'),

  listDms: () => invoke<DmEntry[]>('list_dms'),

  /** the bell's unread count and newest entry, as every feed event also carries them */
  feedSummary: () => invoke<FeedSummary>('feed_summary'),

  /** unread per rail entry, for the badges on the server icons */
  unreadCounts: () => invoke<Record<string, number>>('unread_counts'),

  /** clears Shiver's badge for one server and marks that server's own channels read */
  markServerRead: (entryId: string) => invoke<void>('mark_server_read', { entryId }),

  markNotificationsRead: () => invoke<void>('mark_notifications_read'),

  clearNotifications: () => invoke<void>('clear_notifications'),

  setChannelMuted: (entryId: string, channelId: number, muted: boolean) =>
    invoke<void>('set_channel_muted', { entryId, channelId, muted }),

  /** what a server's menu says beyond its entry */
  serverMenuFacts: (id: string) => invoke<MenuFacts>('server_menu_facts', { id }),

  /** a rail menu as a native menu at the pointer; the chosen item comes back as `EVENTS.menu` */
  showMenu: (entries: MenuEntry[]) => invoke<void>('show_menu', { entries }),

  togglePopup: () => invoke<boolean>('toggle_popup'),

  closePopup: () => invoke<void>('close_popup'),

  /** closes the feed because the user clicked away from it, rather than closing it deliberately */
  dismissPopup: () => invoke<void>('dismiss_popup'),

  openDm: (entryId: string, name: string) => invoke<void>('open_dm', { entryId, name }),
  /** the server the latest `sharkord://` link offered, once */
  takeServerLink: () => invoke<string | null>('take_server_link'),
  selectChannel: (entryId: string, channelId: number | null, target: NotificationTarget | null = null) =>
    invoke<void>('select_channel', { entryId, channelId, target }),
  openMessage: (entry: Pick<Notification, 'entryId' | 'channelId' | 'isDm' | 'author' | 'target'>) =>
    invoke<void>('open_message', {
      entryId: entry.entryId,
      channelId: entry.channelId,
      isDm: entry.isDm,
      author: entry.author,
      target: entry.target
    }),

  exitDmSplit: () => invoke<void>('exit_dm_split'),

  removeServer: (id: string) => invoke<void>('remove_server', { id }),

  reorderServers: (orderedIds: string[]) => invoke<void>('reorder_servers', { orderedIds }),

  reorderRail: (ordered: { kind: 'server' | 'folder'; id: string }[]) =>
    invoke<void>('reorder_rail', { ordered }),

  createFolderWith: (name: string, memberIds: string[]) =>
    invoke<Folder>('create_folder_with', { name, memberIds }),

  setServerFolder: (id: string, folderId: string | null) =>
    invoke<void>('set_server_folder', { id, folderId }),

  renameFolder: (id: string, name: string) => invoke<void>('rename_folder', { id, name }),

  deleteFolder: (id: string) => invoke<void>('delete_folder', { id }),

  setFolderExpanded: (id: string, expanded: boolean) =>
    invoke<void>('set_folder_expanded', { id, expanded }),

  selectServer: (id: string) => invoke<void>('select_server', { id }),

  /** brings a server up hidden, and reports whether its client is already connected */
  prepareServer: (id: string) => invoke<boolean>('prepare_server', { id }),

  voiceStatus: () => invoke<VoiceStatus | null>('voice_status'),

  /** acts on whichever server holds the call, not on the one being viewed */
  voiceControl: (action: 'mic' | 'sound' | 'leave') => invoke<void>('voice_control', { action }),

  showShell: () => invoke<void>('show_shell'),

  /** Downloads and installs the new version; on success the installer takes over and Shiver exits. */
  installUpdate: () => invoke<void>('install_update'),
  /** the newer version Shiver has found, or null when there is none worth mentioning */
  availableUpdate: () => invoke<string | null>('available_update'),
  /** turn one version down, so nothing mentions it again — not even on the next launch */
  skipUpdate: (version: string) => invoke<void>('skip_update', { version }),
  /** opens the project's page in the browser */
  openRepository: () => invoke<void>('open_repository'),
  /** the folder Shiver's log file is in (`logs.rs`) */
  openLogsFolder: () => invoke<void>('open_logs_folder'),
  /** asks now; null means nothing newer. Ignores a skipped version — see `check_for_update` */
  checkForUpdate: () => invoke<string | null>('check_for_update'),
  /** takes back the stored password for one server; the session is left alone */
  forgetPassword: (id: string) => invoke<void>('forget_password', { id }),

  /** Lets one server past the message-size limit (offered only once it has hit it), or puts it back. */
  setAcceptAnySize: (id: string, accept: boolean) =>
    invoke<void>('set_accept_any_size', { id, accept }),
  /** which of a server's messages notify */
  setNotifyLevel: (id: string, level: NotifyLevel) => invoke<void>('set_notify_level', { id, level }),
  /** makes every server ask again for the camera and microphone; resolves with how many had a yes */
  resetMediaPermissions: () => invoke<number>('reset_media_permissions'),
  appVersion: () => invoke<string>('app_version'),

  getSettings: () => invoke<Settings>('get_settings'),

  updateSettings: (settings: Settings) => invoke<void>('update_settings', { settings }),

  /** every site whose links opened without asking asks again */
  forgetTrustedLinks: () => invoke<void>('forget_trusted_links'),

  refreshServerInfo: (id: string) => invoke<ServerEntry>('refresh_server_info', { id })
};
