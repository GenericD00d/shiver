import { invoke } from '@tauri-apps/api/core';

import type {
  DmEntry,
  Folder,
  NotifyLevel,
  PushStatus,
  NewAccount,
  ServerCheck,
  Registry,
  ServerEntry,
  ServerInfo,
  SessionStates,
  Settings
} from './types';

export { errorMessage } from '../../shared/web/errors';

/** Calls into the core. Only Shiver's own pages have IPC; server pages cannot make these. */
export const api = {
  listRegistry: () => invoke<Registry>('list_registry'),

  probeServer: (origin: string) => invoke<ServerInfo>('probe_server', { origin }),
  /** looks a server up and, when credentials are given, says whether it has the Shiver plugin */
  checkServer: (origin: string, identity: string | null, password: string | null) =>
    invoke<ServerCheck>('check_server', { origin, identity, password }),

  /** identity and password are optional: without them the user signs in on the server's own page */
  addServer: (
    origin: string,
    identity: string | null,
    password: string | null,
    accountLabel: string | null,
    rememberPassword: boolean
  ) => invoke<ServerEntry & NewAccount>('add_server', { origin, identity, password, accountLabel, rememberPassword }),

  /** Signs an existing server in again (sessions last a week and cannot be refreshed).
   * Answers a new account's recovery code. */
  signInServer: (id: string, identity: string, password: string, rememberPassword: boolean) =>
    invoke<string | null>('sign_in_server', { id, identity, password, rememberPassword }),

  /** per server: waiting for a sign-in, password kept, a problem watching it, plugin version */
  sessionStates: () => invoke<SessionStates>('session_states'),

  removeServer: (id: string) => invoke<void>('remove_server', { id }),

  reorderRail: (ordered: { kind: 'server' | 'folder'; id: string }[]) =>
    invoke<void>('reorder_rail', { ordered }),
  /** the servers of one folder, in their new order */
  reorderServers: (orderedIds: string[]) => invoke<void>('reorder_servers', { orderedIds }),
  createFolderWith: (name: string, memberIds: string[]) =>
    invoke<Folder>('create_folder_with', { name, memberIds }),
  setServerFolder: (id: string, folderId: string | null) =>
    invoke<void>('set_server_folder', { id, folderId }),
  renameFolder: (id: string, name: string) => invoke<void>('rename_folder', { id, name }),
  deleteFolder: (id: string) => invoke<void>('delete_folder', { id }),
  setFolderExpanded: (id: string, expanded: boolean) =>
    invoke<void>('set_folder_expanded', { id, expanded }),
  selectServer: (id: string, dmUser?: string) => invoke<void>('select_server', { id, dmUser }),

  /** which build this is, for the settings screen and for answering "what are you running" */
  appVersion: () => invoke<string>('app_version'),

  /** takes back the stored password for one server; the session is left alone */
  forgetPassword: (id: string) => invoke<void>('forget_password', { id }),
  /** the newer version, when the core has found one; null otherwise */
  updateAvailable: () => invoke<string | null>('update_available'),
  /** turn one version down, so nothing mentions it again — not even on the next launch */
  skipUpdate: (version: string) => invoke<void>('skip_update', { version }),
  /** opens the project's page in the browser */
  openRepository: () => invoke<void>('open_repository'),
  /** asks GitHub now; null means nothing newer. Ignores a skipped version — see `check_for_update` */
  checkForUpdate: () => invoke<string | null>('check_for_update'),
  /** opens the releases page in the browser, which is where the apk actually comes from */
  openReleases: () => invoke<void>('open_releases'),

  updateSettings: (settings: Settings) => invoke<void>('update_settings', { settings }),
  /** every site whose links opened without asking asks again */
  forgetTrustedLinks: () => invoke<void>('forget_trusted_links'),

  /** re-reads a server's name and logo from its public /info */
  refreshServerInfo: (id: string) => invoke<ServerEntry>('refresh_server_info', { id }),
  markServerRead: (id: string) => invoke<void>('mark_server_read', { id }),
  /** every stored logo as a `data:` uri, by server id */
  serverIcons: () => invoke<Record<string, string>>('server_icons'),

  /** forgets the server's session and password and wipes its page's storage */
  logOutServer: (id: string) => invoke<void>('log_out_server', { id }),

  /** Forgets every session and password Shiver holds; pages' own sign-ins are left alone. */
  forgetSessions: () => invoke<void>('forget_sessions'),

  /** unread per server, counted by the core over its own connections */
  unreadCounts: () => invoke<Record<string, number>>('unread_counts'),

  /** Every server's conversations; only Shiver's own pages can see them. */
  listDms: () => invoke<DmEntry[]>('list_dms'),

  setAcceptAnySize: (id: string, accept: boolean) =>
    invoke<void>('set_accept_any_size', { id, accept }),
  /** which of a server's messages notify */
  setNotifyLevel: (id: string, level: NotifyLevel) => invoke<void>('set_notify_level', { id, level }),
  pushStatus: () => invoke<PushStatus>('push_status'),
  setPushServer: (entryId: string, wanted: boolean) =>
    invoke<void>('set_push_server', { entryId, wanted }),

  /** picks a distributor and asks it for an endpoint per server; the endpoints arrive later */
  setPushDistributor: (distributor: string) =>
    invoke<void>('set_push_distributor', { distributor }),

  /** the server the latest `sharkord://` link offered, once */
  takeServerLink: () => invoke<string | null>('take_server_link')
};
