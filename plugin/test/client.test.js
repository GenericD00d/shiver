import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';

// AGENTS.md: "The plugin's client half never turns stored text into markup". It builds the DOM
// with React's h() and textContent; the one markup it writes is its own icon, a constant.
test('the client writes no markup but its own icon', async () => {
  const source = await readFile(new URL('../client/index.js', import.meta.url), 'utf8');
  const sinks =
    /innerHTML|outerHTML|insertAdjacentHTML|dangerouslySetInnerHTML|createContextualFragment|DOMParser|document\.write|srcdoc|\beval\(|new Function/g;
  const found = source.split('\n').flatMap((line, i) =>
    line.match(sinks) && line.trim() !== 'button.innerHTML = SMILE_ICON;' ? [`${i + 1}: ${line.trim()}`] : [],
  );

  assert.deepEqual(found, []);
  assert.match(source, /^const SMILE_ICON =\n(\s+'[^'$`]*' \+\n)*\s+'[^'$`]*';$/m, 'SMILE_ICON is a plain string literal');
});
