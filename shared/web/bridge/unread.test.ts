import { expect, test } from 'bun:test';

import { watchDmActivity } from './messages';
import { pushMutesToPlugin } from './plugin';
import { unreadCounts, unreadIn } from './unread';

const channels = [3, 4, 5].map((id) => ({ id, name: `c${id}` }));
const subscribe = (id: number, path: string) => JSON.stringify({ id, method: 'subscription', params: { path } });

test('unread is followed from the join on, and muted channels are left out of it', () => {
  class Socket extends EventTarget {
    send() {}

    receive(id: number, data: unknown) {
      this.dispatchEvent(Object.assign(new Event('message'), { data: JSON.stringify({ id, result: { type: 'data', data } }) }));
    }
  }

  (globalThis as { window?: unknown }).window = { WebSocket: Socket };
  watchDmActivity({ onMessage: () => {}, onDmTimes: () => {} });

  const socket = new Socket() as Socket & { send: (data: string) => void };
  const total = (...muted: number[]) => unreadIn(channels, unreadCounts().unread ?? new Map(), new Set(muted));

  socket.send(subscribe(8, 'channels.onReadStateDelta'));
  // nothing is known before the join
  socket.receive(8, { channelId: 3, delta: 1 });
  expect(unreadCounts().unread).toBeNull();

  socket.send(JSON.stringify({ id: 1, method: 'query', params: { path: 'others.joinServer' } }));
  socket.send(subscribe(7, 'channels.onReadStateUpdate'));
  // a channel that is gone (9) is in no total
  socket.receive(1, { directMessages: [], readStates: { 3: 2, 4: 150, 9: 7, 5: 'x' } });
  expect(total()).toBe(152);
  expect(total(4)).toBe(2);

  socket.receive(8, { channelId: 4, delta: 1 });
  socket.receive(8, { channelId: 5, delta: 1 });
  expect(total()).toBe(154);
  expect(total(4)).toBe(3);

  socket.receive(7, { channelId: 3, count: 0 });
  socket.receive(7, { channelId: 5, count: 0 });
  expect(total(4)).toBe(0);
  expect(total()).toBe(151);
});

test("a mute changes only its channel in the plugin's list, so one made on another device stays", async () => {
  let stored = [1, 9];
  const page = Object.assign(new EventTarget(), {
    __SHIVER_PLUGIN__: { version: 2 },
    location: { origin: 'https://chat.example' },
    setTimeout: globalThis.setTimeout,
    clearTimeout: globalThis.clearTimeout,
    postMessage: ({ id, action, payload }: { id: string; action: string; payload?: { mutedChannels: number[] } }) => {
      if (action === 'setMutedChannels') stored = payload!.mutedChannels;

      const data = { source: 'shiver-plugin', id, ok: true, result: { mutedChannels: stored } };

      queueMicrotask(() =>
        page.dispatchEvent(Object.assign(new Event('message'), { data, source: page, origin: page.location.origin }))
      );
    }
  });

  (globalThis as { window?: unknown }).window = page;

  // the page knows only of 1; 9 was muted elsewhere. Two quick toggles both hold
  const first = pushMutesToPlugin(new Set([1]), new Set([1, 4]));
  const second = pushMutesToPlugin(new Set([1, 4]), new Set([4]));

  expect(await first).toEqual([1, 9, 4]);
  expect(await second).toEqual([9, 4]);
});
