// The real services for the browser tests: `heptgond` with the simulator and the test broker behind a
// proxy, and `heptgon-ui`. Each test has its own ones.
import { test as base, expect, type APIRequestContext, type Page } from '@playwright/test';
import { execFileSync, spawn, spawnSync, type ChildProcess } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, renameSync, rmSync, symlinkSync, writeFileSync } from 'node:fs';
import { connect, createServer, type AddressInfo, type Server, type Socket } from 'node:net';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';

const PROGRAMS = join(import.meta.dirname, '../../../../target/debug');
const BROKER = { host: process.env.HEPTGON_TEST_MQTT_HOST ?? '127.0.0.1', port: 11883 };

const listen = (server: Server, port = 0) =>
  new Promise<number>((done, failed) => {
    server.once('error', failed);
    server.listen(port, '127.0.0.1', () => done((server.address() as AddressInfo).port));
  });

async function freePort(): Promise<number> {
  const server = createServer();
  const port = await listen(server);
  await new Promise((done) => server.close(done));
  return port;
}

/** Stands between the gateway and the broker, so that a test can cut the connection. */
class Proxy {
  port = 0;
  /** What the gateway sent to the broker. */
  sent: Buffer[] = [];
  #server?: Server;
  #open = new Set<Socket>();

  async restore() {
    this.#server = createServer((near) => {
      const far = connect(BROKER);
      near.on('data', (chunk: Buffer) => this.sent.push(chunk));
      for (const [from, to] of [[near, far], [far, near]] as const) {
        this.#open.add(from);
        from.pipe(to);
        from.on('error', () => {});
        from.on('close', () => {
          this.#open.delete(from);
          to.destroy();
        });
      }
    });
    this.port = await listen(this.#server, this.port);
  }

  cut() {
    this.#server?.close();
    for (const socket of this.#open) socket.destroy();
  }
}

export const PRESS = `
  - id: press-01
    connector: sim
    asset: line1/press01
    interval_ms: 500
    points:
      - { path: spindle/speed, address: 'ramp:min=0,max=3000,period_s=20', type: float64, unit: rpm }
      - { path: counter, address: 'counter:step=1', type: int32 }
      - { path: running, address: 'toggle:period_s=4', type: bool }`;

export const OVEN = `
  - id: oven-02
    connector: sim
    asset: line2/oven02
    interval_ms: 500
    points:
      - { path: temperature, address: 'sine:amplitude=20,offset=180,period_s=30', type: float64, unit: °C }`;

/** One JSON-RPC request of an AI agent: over HTTPS with its token, no cookie and no `Origin`. */
export const ask = (request: APIRequestContext, url: string, token: string, method: string, params: object = {}) =>
  request.post(`${url}mcp`, {
    headers: { authorization: `Bearer ${token}`, accept: 'application/json, text/event-stream' },
    data: { jsonrpc: '2.0', id: 1, method, params },
  });

/** What a tool answers. */
export async function callTool(request: APIRequestContext, url: string, token: string, name: string, args: object = {}) {
  const response = await ask(request, url, token, 'tools/call', { name, arguments: args });
  expect(response.status(), await response.text()).toBe(200);
  const { result } = await response.json();
  expect(result.isError ?? false, JSON.stringify(result.structuredContent)).toBe(false);
  return result.structuredContent;
}

export class Gateway {
  readonly user = 'maria';
  /** Made up for each test, so that nothing in a trace is of use later. */
  readonly password = randomUUID();
  readonly proxy = new Proxy();
  url = '';
  #dir = mkdtempSync(join(tmpdir(), 'heptgon-ui-e2e-'));
  /** Its topics on the shared broker begin with this. */
  readonly enterprise = basename(this.#dir);
  #api = 0;
  #daemon?: ChildProcess;
  #ui?: ChildProcess;

  /** With `null`: as after `setup` on an empty install, so no config and no daemon. */
  async start(connections: string | null) {
    // A first config has no `node.api`, so the daemon then listens on its default port.
    const [api, port] = [connections === null ? 8080 : await freePort(), await freePort()];
    await this.proxy.restore();
    this.#api = api;
    this.url = `https://127.0.0.1:${port}/`;
    const state = join(this.#dir, 'ui');
    mkdirSync(state);
    writeFileSync(
      join(this.#dir, 'ui.yaml'),
      `listen: 127.0.0.1:${port}
hosts: [127.0.0.1]
api: 127.0.0.1:${api}
token_file: ${this.#dir}/ui-token
state_dir: ${state}
config_file: ${this.#dir}/heptgon.yaml
tls: { cert: ${state}/cert.pem, key: ${state}/key.pem }
mcp: { enabled: true }
`,
    );
    this.#run(['cert', 'create', '--host', '127.0.0.1']);
    this.#run(['user', 'add', this.user, '--role', 'engineer', '--password-stdin'], this.password);
    // The layout that `heptgon-ui setup` leaves.
    mkdirSync(join(this.#dir, 'managed'));
    symlinkSync('managed/heptgon.yaml', this.configFile);
    if (connections !== null) {
      this.configure(connections);
      await this.startDaemon();
    }
    // As `StateDirectory=` of the unit does; the token of a config without `token_file` goes there.
    mkdirSync(join(this.#dir, 'state'), { recursive: true });
    await this.startUi();
  }

  #run(args: string[], input = '') {
    execFileSync(join(PROGRAMS, 'heptgon-ui'), [...args, '--config', join(this.#dir, 'ui.yaml')], { input });
  }

  /** The path that both services read. */
  get configFile() {
    return join(this.#dir, 'heptgon.yaml');
  }

  get dir() {
    return this.#dir;
  }

  readConfig() {
    return readFileSync(this.configFile, 'utf8');
  }

  /** As an editor that saves in place (`root` on the managed file). */
  editConfig(text: string) {
    writeFileSync(this.configFile, text);
  }

  /** As an editor that puts a plain file in the place of the link. */
  replaceLink(text: string) {
    const temp = join(this.#dir, 'edited');
    writeFileSync(temp, text);
    renameSync(temp, this.configFile);
  }

  configure(connections: string) {
    writeFileSync(
      this.configFile,
      // The broker lets in one client for each node id.
      `node:
  id: ${this.enterprise}
  enterprise: ${this.enterprise}
  site: demo
  hierarchy: [line, asset]
  api: { bind: '127.0.0.1:${this.#api}', token_file: ${this.#dir}/token }
sinks:
  - id: json-uns
    type: mqtt-json
    url: mqtt://127.0.0.1:${this.proxy.port}
    qos: 1
    queue: { overflow: drop_oldest }
  - id: sparkplug
    type: mqtt-sparkplug
    url: mqtt://${BROKER.host}:${BROKER.port}
    group_id: ${this.enterprise}
    queue: { overflow: drop_oldest }
connections:${connections}
`,
    );
  }

  /** As `systemctl reload heptgond`. */
  reload() {
    this.#daemon!.kill('SIGHUP');
  }

  async startDaemon() {
    const args = ['--config', join(this.#dir, 'heptgon.yaml')];
    this.#daemon = await this.#spawn('heptgond', args, 'management API listening');
  }

  /** As `heptgon-first-run.path`. */
  async startDaemonWhenConfigured() {
    await expect.poll(() => existsSync(this.configFile), { message: 'the config is written' }).toBe(true);
    await this.startDaemon();
  }

  /** Where the gateway reaches the test broker. */
  get broker() {
    return `mqtt://127.0.0.1:${this.proxy.port}`;
  }

  async startUi() {
    const args = ['serve', '--config', join(this.#dir, 'ui.yaml')];
    this.#ui = await this.#spawn('heptgon-ui', args, 'web UI listening');
  }

  async stopDaemon() {
    await stop(this.#daemon);
  }

  async stopUi() {
    await stop(this.#ui);
  }

  async killUi() {
    await stop(this.#ui, 'SIGKILL');
  }

  async #spawn(program: string, args: string[], ready: string): Promise<ChildProcess> {
    const file = join(this.#dir, `${program}.log`);
    const before = this.log(program).length;
    const env = {
      ...process.env,
      STATE_DIRECTORY: join(this.#dir, 'state'),
      HEPTGON_SHARED_TOKEN_FILE: join(this.#dir, 'ui-token'),
    };
    const child = spawn(join(PROGRAMS, program), args, { env, stdio: ['ignore', 'ignore', openSync(file, 'a')] });
    child.on('error', () => {});
    await expect
      .poll(() => this.log(program).slice(before), { message: `${program} starts` })
      .toContain(ready);
    return child;
  }

  log(program: string): string {
    try {
      return readFileSync(join(this.#dir, `${program}.log`), 'utf8');
    } catch {
      return '';
    }
  }

  async end() {
    await this.stopUi();
    await this.stopDaemon();
    this.proxy.cut();
    // The broker is shared, so nothing stays on it.
    const topics = [`${this.enterprise}/#`, `spBv1.0/${this.enterprise}/#`].flatMap((t) => ['-t', t]);
    const broker = ['-h', BROKER.host, '-p', String(BROKER.port), '-W', '1'];
    spawnSync('mosquitto_sub', [...broker, ...topics, '--retained-only', '--remove-retained']);
    rmSync(this.#dir, { recursive: true, force: true });
  }

  async signIn(page: Page) {
    // The forms with every step on one page.
    await page.addInitScript(() => localStorage.setItem('heptgon.form-all', '1'));
    await page.goto(this.url);
    await page.getByLabel('User name').fill(this.user);
    await page.getByLabel('Password').fill(this.password);
    await page.getByRole('button', { name: 'Sign in' }).click();
    await expect(page.getByRole('navigation')).toBeVisible();
  }
}

async function stop(child?: ChildProcess, signal: NodeJS.Signals = 'SIGTERM') {
  if (!child || child.exitCode !== null || child.signalCode !== null) return;
  const ended = new Promise((done) => child.once('exit', done));
  child.kill(signal);
  await ended;
}

export const test = base.extend<{ connections: string | null; gateway: Gateway; onlyHere: void }>({
  connections: [PRESS + OVEN, { option: true }],

  gateway: async ({ connections }, use, info) => {
    const gateway = new Gateway();
    try {
      await gateway.start(connections);
      await use(gateway);
    } finally {
      if (info.status !== info.expectedStatus) {
        for (const program of ['heptgond', 'heptgon-ui']) {
          await info.attach(`${program}.log`, { body: gateway.log(program), contentType: 'text/plain' });
        }
      }
      await gateway.end();
    }
  },

  // In every test: the pages ask nobody but their own server, and break no rule of its policy.
  onlyHere: [
    async ({ context, gateway }, use) => {
      const wrong: string[] = [];
      context.on('request', (request) => {
        if (!request.url().startsWith(gateway.url)) wrong.push(request.url());
      });
      context.on('page', (page) => page.on('websocket', (socket) => wrong.push(socket.url())));
      context.on('console', (message) => {
        if (message.text().includes('Content Security Policy')) wrong.push(message.text());
      });
      context.on('weberror', (error) => wrong.push(String(error.error())));
      await use();
      expect(wrong).toEqual([]);
    },
    { auto: true },
  ],
});

export { expect };
