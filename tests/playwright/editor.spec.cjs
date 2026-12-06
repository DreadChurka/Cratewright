const { test, expect } = require('./fixture.cjs');
const fs = require('node:fs/promises');
const path = require('node:path');

test('edit the native buffer and preserve a conflicting edit', async ({ editor, workspace }) => {
  await editor.open('src/lib.rs');
  const before = await editor.read();
  await editor.replace(before, 'pub fn ready() {}\n');
  const after = await editor.read();
  expect(after.text).toBe('pub fn ready() {}\n');
  expect(after.dirty).toBe(true);
  await expect(editor.replace(before, '// stale')).rejects.toThrow(/changed/i);
  expect(await fs.readFile(path.join(workspace, 'src/lib.rs'), 'utf8')).toBe(before.text);
});

test('open the manifest in an independent window', async ({ editor, workspace }) => {
  const initial = await editor.read();
  expect(initial.path).toBe(path.join(workspace, 'Cargo.toml'));
  expect(initial.dirty).toBe(false);
});
