import type { ShiverTheme } from '../../shared/web/bridge/theme';

export type ShiverConfig = {
  entryId: string;
  origin: string;
  serverName: string;
  /** null while the user is on Sharkord's own colours */
  theme: ShiverTheme | null;
  muted: number[];
  /** Shiver's own page, navigated to for the rail (`#home`) or to leave (there is no IPC) */
  home: string;
  /** open the DM with this person on arrival */
  openDmUser: string | null;
  /** endpoints this server's plugin should forget (push was turned off for it) */
  retiredPushEndpoints: string[];
  /** this server's own session, used to reconnect; never another server's */
  session: string | null;
  /** this server's per-channel unread floor to store in the companion plugin */
  readFloor?: Record<string, number> | null;
  /** this entry's own UnifiedPush endpoint, for the plugin's relay */
  pushEndpoint: string | null;
  minimiseAttachments: boolean;
  /** percentage of Sharkord's own sound level */
  soundVolume: number;
};

declare global {
  interface Window {
    __SHIVER__?: ShiverConfig;
    __SHIVER_MOBILE_INSTALLED__?: boolean;
    __SHIVER_SET_THEME__?: (theme: ShiverTheme | null) => void;
    /** polled by the core: this server's muted channels */
    __SHIVER_MUTED__?: () => number[];
    /** called by the core with the plugin's list, when its own connection read a newer one */
    __SHIVER_SET_MUTED__?: (muted: number[]) => void;
    /** polled by the core: links to open in the browser (handed over once) */
    __SHIVER_OPEN__?: () => string[];
    /** each channel's latest message time since the last read, as `[channel id, ms]` */
    __SHIVER_SEEN__?: () => [number, number][];
    /** this server's conversations, when they changed since the last read; null otherwise */
    __SHIVER_DMS__?: () => { channelId: number; name: string; iconUrl: string | null }[] | null;
    /** polled by the core: retired push endpoints the plugin confirmed clearing (handed over once) */
    __SHIVER_CLEARED__?: () => string[];
    /** the user chose Disconnect in the server menu, and this page is at its connect form since */
    __SHIVER_DISCONNECTED__?: () => boolean;
    /** past the connect form, with its own user known */
    __SHIVER_SIGNED_IN__?: () => boolean;
    __SHIVER_PLUGIN_STATE__?: () => string | null;
    /** asked by the activity on a back press; true when the page used it */
    __SHIVER_BACK__?: () => boolean;
    /** asked by the core: open the conversation with this user, chosen in Shiver's DM list over the page */
    __SHIVER_OPEN_DM__?: (userName: unknown) => void;
    __SHIVER_MARK_ALL_READ__?: () => void;
  }
}
