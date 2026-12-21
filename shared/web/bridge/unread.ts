/**
 * Leaves muted channels out of the unread badges Sharkord adds up itself: the one on its channel list
 * button (a narrow page) and a collapsed category's. Sharkord counts every channel in both, and
 * offers no per-channel counts, so they are followed on the page's socket (`messages.ts`). A muted
 * channel's own pill is hidden by `installMuteStyles`.
 */

import { onDomSettled } from './dom';
import { type SharkordChannel, sharkordStore } from './sharkord';

type Counts = {
  /** channel id -> unread; null until the page has joined */
  unread: Map<number, number> | null;
  changed?: () => void;
};

/** on `window`, so that Android's document-start script and its bridge share them */
const COUNTS = Symbol.for('shiver.unread');

export const unreadCounts = () => ((window as unknown as { [COUNTS]?: Counts })[COUNTS] ??= { unread: null });

const isCount = (value: unknown): value is number => Number.isSafeInteger(value) && (value as number) >= 0;

/** The join's counts, which replace what was known. */
export function noteJoinedUnread(readStates: unknown) {
  const counts = unreadCounts();

  counts.unread = new Map(
    Object.entries(readStates && typeof readStates === 'object' ? readStates : {})
      .filter((entry): entry is [string, number] => isCount(entry[1]))
      .map(([id, count]) => [Number(id), count])
  );
  counts.changed?.();
}

/** One update, as Sharkord takes it: a `count` replaces the channel's, a `delta` adds to it. */
export function noteUnread(update: Record<string, unknown> | null) {
  const counts = unreadCounts();
  const channelId = update?.channelId;

  if (!counts.unread || !Number.isSafeInteger(channelId)) return;

  const { count, delta } = update as { count?: unknown; delta?: unknown };

  if (isCount(count)) counts.unread.set(channelId as number, count);
  else if (Number.isSafeInteger(delta)) {
    counts.unread.set(channelId as number, Math.max(0, (counts.unread.get(channelId as number) ?? 0) + (delta as number)));
  }

  counts.changed?.();
}

/** Unread in `channels`, without the muted ones. */
export const unreadIn = (channels: readonly SharkordChannel[], unread: ReadonlyMap<number, number>, muted: ReadonlySet<number>) =>
  channels.reduce((total, { id }) => total + (muted.has(id) ? 0 : (unread.get(id) ?? 0)), 0);

const BADGE = '[data-testid="unread-count"]';
/** the channel list button's badge, or the plain dot it becomes past 99 */
const LIST_BADGE = `[class~="relative"][class~="md:hidden"] > :is(${BADGE}, span[class~="size-2.5"])`;
const CATEGORY = '[data-testid="category-item"]';

/** Keeps the badges right from here on; returns what to call when `muted` changes. */
export function installUnreadBadges(muted: () => ReadonlySet<number>) {
  let corrected = false;

  const show = (badge: HTMLElement, count: number) => {
    const text = badge.firstChild;
    const label = count > 99 ? '99+' : String(count);

    badge.style.display = count ? '' : 'none';

    // the text node React keeps, so its own next update lands in it (the dot has none)
    if (count && text instanceof Text && text.data !== label) text.data = label;
  };

  const correct = () => {
    const { unread } = unreadCounts();

    // Sharkord's own numbers are right until something is muted, and need putting back after
    corrected ||= muted().size > 0;

    if (!corrected || !unread) return;

    const channels = sharkordStore()?.getState().channels ?? [];

    for (const badge of document.querySelectorAll<HTMLElement>(LIST_BADGE)) show(badge, unreadIn(channels, unread, muted()));

    for (const category of document.querySelectorAll<HTMLElement>(CATEGORY)) {
      // its header is its first child; the channels' own pills are in the list after it
      const badge = category.firstElementChild?.querySelector<HTMLElement>(BADGE);

      if (!badge) continue;

      const id = Number(category.dataset.categoryId);

      show(badge, unreadIn(channels.filter((channel) => channel.categoryId === id), unread, muted()));
    }
  };

  // after Sharkord has drawn the same news: a count past 99 changes without the page changing
  const soon = () => requestAnimationFrame(correct);

  unreadCounts().changed = soon;
  onDomSettled(correct);
  soon();

  return soon;
}
