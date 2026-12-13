import { expect, test } from 'bun:test';

import { afterToolbarClick } from './touch';

/** An element that is inside whatever `within` names, by selector. */
const clicked = (within: Record<string, Element>) =>
  ({ closest: (selector: string) => within[selector] ?? null }) as unknown as Element;

const toolbar = (holds: Element[]) => ({ contains: (node: Node | null) => holds.includes(node as Element) }) as unknown as Element;

const quickReaction = {} as Element;
const picker = {} as Element;

test('a quick reaction in the held toolbar hides it at once', () => {
  const target = clicked({ 'button[title^=":"][title$=":"]': quickReaction });

  expect(afterToolbarClick(target, toolbar([quickReaction]))).toBe('now');
});

test('a pick in the emoji picker the toolbar opened hides it once the picker closes', () => {
  const target = clicked({ '[data-radix-popper-content-wrapper]': picker });

  expect(afterToolbarClick(target, toolbar([]))).toBe('if-closed');
});

test("an emoji in the picker, titled like a quick reaction, still waits for the picker to close", () => {
  const target = clicked({ 'button[title^=":"][title$=":"]': quickReaction, '[data-radix-popper-content-wrapper]': picker });

  expect(afterToolbarClick(target, toolbar([]))).toBe('if-closed');
});

test('a quick reaction outside the held toolbar leaves it', () => {
  const target = clicked({ 'button[title^=":"][title$=":"]': quickReaction });

  expect(afterToolbarClick(target, toolbar([]))).toBeNull();
});

test('other taps in the toolbar, such as Reply or Edit, leave it to Sharkord', () => {
  expect(afterToolbarClick(clicked({}), toolbar([]))).toBeNull();
});

test('with no toolbar held there is nothing to hide', () => {
  const target = clicked({ 'button[title^=":"][title$=":"]': quickReaction });

  expect(afterToolbarClick(target, null)).toBeNull();
});
