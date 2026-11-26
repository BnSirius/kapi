// Aksan paleti panelde (theme.js) ve uygulamada (app/src/lib/accent.ts) ayrı yazılı; ikisi aynı kalmalı.
import test from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';

const root = new URL('../../', import.meta.url);
const rows = text => [...text.matchAll(/id: '([a-z]+)'.*?dark: '(#[0-9a-f]{6})', darkInk: '(#[0-9a-f]{6})', light: '(#[0-9a-f]{6})', lightInk: '(#[0-9a-f]{6})'/g)].map(match => match.slice(1).join(' '));

test('panel ve uygulama aynı aksan paletini aynı sırayla taşır; turkuaz ilk sıradadır', async () => {
  const panel = rows(await readFile(new URL('panel/assets/theme.js', root), 'utf8'));
  const app = rows(await readFile(new URL('app/src/lib/accent.ts', root), 'utf8'));
  assert.equal(panel.length, 9);
  assert.deepEqual(panel, app);
  assert.match(panel[0], /^turkuaz #2dd4bf /);
});
