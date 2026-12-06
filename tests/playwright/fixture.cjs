const { test: base, expect } = require('@playwright/test');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const fs = require('node:fs/promises');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const readline = require('node:readline');
const { setTimeout: delay } = require('node:timers/promises');

async function connect(filename, child) {
  for (let attempt = 0; attempt < 150; attempt++) {
    if (child.exitCode !== null || child.signalCode)
      throw new Error('Cratewright exited before its MCP socket was ready');
    const socket = net.createConnection(filename);
    try {
      await once(socket, 'connect');
      return socket;
    } catch (error) {
      socket.destroy();
      if (!['ENOENT', 'ECONNREFUSED'].includes(error.code)) throw error;
      await delay(100);
    }
  }
  throw new Error('Timed out waiting for the Cratewright window');
}

function client(socket) {
  const pending = new Map();
  let nextId = 0;
  readline.createInterface({ input: socket }).on('line', line => {
    const message = JSON.parse(line);
    const waiter = pending.get(message.id);
    if (!waiter) return;
    pending.delete(message.id);
    if (message.error) waiter.reject(new Error(message.error.message));
    else waiter.resolve(message.result);
  });
  const disconnect = () => {
    for (const waiter of pending.values()) waiter.reject(new Error('Cratewright disconnected'));
    pending.clear();
  };
  socket.on('error', disconnect);
  socket.on('close', disconnect);
  function send(message) {
    socket.write(JSON.stringify({ jsonrpc: '2.0', ...message }) + '\n');
  }
  function request(method, params) {
    if (socket.destroyed) return Promise.reject(new Error('Cratewright disconnected'));
    const id = ++nextId;
    return new Promise((resolve, reject) => {
      pending.set(id, { resolve, reject });
      send({ id, method, params });
    });
  }
  async function call(name, args) {
    const result = await request('tools/call', { name, arguments: args });
    const text = result.content[0].text;
    if (result.isError) throw new Error(text);
    return text;
  }
  return {
    async initialize() {
      await request('initialize', { protocolVersion: '2025-11-25', capabilities: {},
        clientInfo: { name: 'playwright-cratewright', version: '1' } });
      send({ method: 'notifications/initialized' });
    },
    read: async () => JSON.parse(await call('read_editor', {})),
    open: filename => call('open_file', { path: filename }),
    replace: (snapshot, text) => call('replace_buffer', {
      path: snapshot.path, expected_text: snapshot.text, text,
    }),
  };
}

const test = base.extend({
  workspace: async ({}, use) => {
    const root = await fs.mkdtemp(path.join(os.tmpdir(), 'cratewright-project-'));
    try {
      await fs.mkdir(path.join(root, 'src'));
      await fs.writeFile(path.join(root, 'Cargo.toml'), "[package]\nname='demo'\nversion='0.1.0'\nedition='2024'\n");
      await fs.writeFile(path.join(root, 'src/lib.rs'), '// original\n');
      await use(root);
    } finally {
      await fs.rm(root, { recursive: true, force: true });
    }
  },
  editor: async ({ workspace }, use) => {
    const runtime = await fs.mkdtemp(path.join(os.tmpdir(), 'cratewright-runtime-'));
    const executable = process.env.CRATEWRIGHT_BIN || path.resolve(__dirname, '../../target/debug/cratewright');
    const env = { ...process.env, XDG_RUNTIME_DIR: runtime };
    // X11/Xvfb keeps the private MCP runtime independent of the desktop compositor.
    delete env.WAYLAND_DISPLAY;
    let child, socket, closed;
    try {
      child = spawn(executable, ['--share', workspace], { env, stdio: ['ignore', 'ignore', 'inherit'] });
      closed = new Promise(resolve => child.once('close', resolve));
      await once(child, 'spawn');
      socket = await connect(path.join(runtime, 'cratewright-mcp.sock'), child);
      const editor = client(socket);
      await editor.initialize();
      await use(editor);
    } finally {
      socket?.destroy();
      if (child?.pid) {
        child.kill();
        const force = setTimeout(() => child.kill('SIGKILL'), 2000);
        try { await closed; } finally { clearTimeout(force); }
      }
      await fs.rm(runtime, { recursive: true, force: true });
    }
  },
});
module.exports = { test, expect };
