import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ConfigStore } from "../src/config";
import { CLOSE_REPLACED, CLOSE_REVOKED, IDLE_TIMEOUT_S, startHub } from "../src/hub";
import { createSelfSigned, fingerprintOf } from "../src/tls";

let dir: string;
let store: ConfigStore;
let hub: ReturnType<typeof startHub>;
let macToken: string;
let phoneToken: string;
let mac2Token: string;
const open: WebSocket[] = [];

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "lite-bridge-hub-"));
  store = ConfigStore.inDataDir(dir);
  macToken = store.issueToken("mac", "mac", "Mac", false);
  phoneToken = store.issueToken("phone", "android", "Phone", false);
  mac2Token = store.issueToken("mac2", "mac", "Mac 2", false);
  hub = startHub({ hostname: "127.0.0.1", port: 0, store, approve: async () => true, log: () => {} });
});

afterEach(() => {
  for (const ws of open) ws.close();
  open.length = 0;
  hub.stop();
  rmSync(dir, { recursive: true, force: true });
});

type Client = { ws: WebSocket; next(): Promise<string | ArrayBuffer>; closed: Promise<number> };

async function connect(token: string, query = ""): Promise<Client> {
  const ws = new WebSocket(`ws://127.0.0.1:${hub.port}/v1/ws${query}`, { headers: { Authorization: `Bearer ${token}` } } as never);
  ws.binaryType = "arraybuffer";
  open.push(ws);
  const queue: (string | ArrayBuffer)[] = [];
  const waiters: ((v: string | ArrayBuffer) => void)[] = [];
  ws.onmessage = (e) => (waiters.length ? waiters.shift()!(e.data) : queue.push(e.data));
  const closed = new Promise<number>((resolve) => (ws.onclose = (e) => resolve(e.code)));
  await new Promise((resolve, reject) => {
    ws.onopen = resolve;
    ws.onerror = reject;
  });
  const next = () =>
    queue.length
      ? Promise.resolve(queue.shift()!)
      : new Promise<string | ArrayBuffer>((resolve, reject) => {
          waiters.push(resolve);
          setTimeout(() => {
            const index = waiters.indexOf(resolve);
            if (index < 0) return;
            waiters.splice(index, 1);
            reject(new Error("timed out waiting for a frame"));
          }, 1000);
        });
  return { ws, next, closed };
}

/** Bun's `.rejects.toThrow` passed here even when the frame arrived, so check the outcome by hand. */
async function expectNothing(frame: Promise<unknown>) {
  const outcome = await frame.then((value) => ({ arrived: value }), (error: Error) => ({ error: error.message }));
  expect(outcome).toEqual({ error: "timed out waiting for a frame" });
}

async function nextOfType(client: Client, type: string) {
  for (;;) {
    const frame = await client.next();
    if (typeof frame === "string" && JSON.parse(frame).type === type) return JSON.parse(frame);
  }
}

test("rejects a request without a valid token", async () => {
  const response = await fetch(`http://127.0.0.1:${hub.port}/v1/ws`, { headers: { Authorization: "Bearer nope" } });
  expect(response.status).toBe(401);
});

test("relays clipboard text to the other device with the sender id, never back to the sender", async () => {
  const mac = await connect(macToken);
  const phone = await connect(phoneToken);
  expect((await nextOfType(mac, "HELLO")).peers).toEqual([]);
  expect((await nextOfType(mac, "HELLO")).peers).toEqual([{ id: "phone", label: "Phone", platform: "android" }]);

  phone.ws.send(JSON.stringify({ type: "CLIP_TEXT", id: "1", sha256: "x", text: "안녕", ts: 1, from: "spoofed" }));
  expect(await nextOfType(mac, "CLIP_TEXT")).toEqual({ type: "CLIP_TEXT", id: "1", sha256: "x", text: "안녕", ts: 1, from: "phone" });

  phone.ws.send(JSON.stringify({ type: "OTP_DETECTED", code: "482910", sourceApp: "sms", ts: 2 }));
  expect((await nextOfType(mac, "OTP_DETECTED")).code).toBe("482910");
  await expectNothing(nextOfType(phone, "OTP_DETECTED"));
});

test("drops frames whose type is not part of the protocol", async () => {
  const mac = await connect(macToken);
  const phone = await connect(phoneToken);
  await nextOfType(mac, "HELLO");
  await nextOfType(mac, "HELLO");
  phone.ws.send(JSON.stringify({ type: "HELLO", deviceId: "mac", peers: [] }));
  phone.ws.send("not json");
  phone.ws.send(JSON.stringify({ type: "OTP_DETECTED", code: "1234", ts: 1 }));
  expect(JSON.parse((await mac.next()) as string).type).toBe("OTP_DETECTED");
});

test("drops binary input when no control route exists", async () => {
  const mac = await connect(macToken);
  const phone = await connect(phoneToken);
  await nextOfType(phone, "HELLO");
  mac.ws.send(new Uint8Array([0x01, 0x00, 0x05, 0xff, 0xfb]));
  await expectNothing(phone.next());
});

test("a second connection from the same device replaces the first", async () => {
  const first = await connect(phoneToken);
  await connect(phoneToken);
  expect(await first.closed).toBe(CLOSE_REPLACED);
});

test("rotating a token closes the open socket and rejects the old token", async () => {
  const phone = await connect(phoneToken);
  store.issueToken("phone", "android", undefined, true);
  expect(await phone.closed).toBe(CLOSE_REVOKED);
  const response = await fetch(`http://127.0.0.1:${hub.port}/v1/ws`, { headers: { Authorization: `Bearer ${phoneToken}` } });
  expect(response.status).toBe(401);
});

test("serves on a data directory that does not exist yet and picks up the first device", async () => {
  const fresh = join(dir, "not", "yet");
  const freshStore = ConfigStore.inDataDir(fresh);
  const freshHub = startHub({ hostname: "127.0.0.1", port: 0, store: freshStore, log: () => {} });
  try {
    const token = freshStore.issueToken("late", "mac", undefined, false);
    await Bun.sleep(1200);
    const ws = new WebSocket(`ws://127.0.0.1:${freshHub.port}/v1/ws`, { headers: { Authorization: `Bearer ${token}` } } as never);
    const hello = await new Promise<string>((resolve, reject) => {
      ws.onmessage = (e) => resolve(e.data as string);
      ws.onerror = reject;
    });
    ws.close();
    expect(JSON.parse(hello)).toEqual({
      type: "HELLO",
      protocol: 2,
      deviceId: "late",
      peers: [],
      devices: [{ id: "late", label: "late", platform: "mac", online: true }],
      idleTimeout: IDLE_TIMEOUT_S,
    });
  } finally {
    freshHub.stop();
  }
});

async function threeDevices() {
  const mac = await connect(macToken);
  const mac2 = await connect(mac2Token);
  const phone = await connect(phoneToken);
  await Bun.sleep(100);
  const drain = async (c: Client) => {
    for (;;) {
      try {
        await c.next();
      } catch {
        return;
      }
    }
  };
  await Promise.all([drain(mac), drain(mac2), drain(phone)]);
  return { mac, mac2, phone };
}

const isTimeout = (p: Promise<unknown>) => p.then(() => false, (e: Error) => e.message.includes("timed out"));

test("a frame with `to` reaches only the named device, without the `to` field", async () => {
  const { mac, mac2, phone } = await threeDevices();
  phone.ws.send(JSON.stringify({ type: "OTP_DETECTED", code: "482910", ts: 1, to: ["mac2"] }));
  expect(await nextOfType(mac2, "OTP_DETECTED")).toEqual({ type: "OTP_DETECTED", code: "482910", ts: 1, from: "phone" });
  expect(await isTimeout(mac.next())).toBe(true);
});

test("a frame without `to` reaches every other device", async () => {
  const { mac, mac2, phone } = await threeDevices();
  mac.ws.send(JSON.stringify({ type: "CLIP_TEXT", id: "1", sha256: "x", text: "hi", ts: 1 }));
  expect((await nextOfType(phone, "CLIP_TEXT")).text).toBe("hi");
  expect((await nextOfType(mac2, "CLIP_TEXT")).text).toBe("hi");
});

test("input flows only between a controller and its target, both ways", async () => {
  const { mac, mac2, phone } = await threeDevices();
  mac.ws.send(JSON.stringify({ type: "CONTROL_MODE", active: true, target: "phone" }));
  expect(await nextOfType(phone, "CONTROL_MODE")).toMatchObject({ type: "CONTROL_MODE", active: true, target: "phone", from: "mac" });
  expect(await nextOfType(mac, "CONTROL_MODE")).toMatchObject({ active: true, target: "phone" });

  mac.ws.send(new Uint8Array([0x01, 0x00, 0x05, 0xff, 0xfb]));
  expect(new Uint8Array((await phone.next()) as ArrayBuffer)).toEqual(new Uint8Array([0x01, 0x00, 0x05, 0xff, 0xfb]));
  phone.ws.send(new Uint8Array([0x7f, 1, 2, 3]));
  expect(new Uint8Array((await mac.next()) as ArrayBuffer)).toEqual(new Uint8Array([0x7f, 1, 2, 3]));
  expect(await isTimeout(mac2.next())).toBe(true);
});

test("mouse movement relays over UDP with the route's token, and over the WebSocket until the phone says hello", async () => {
  const { mac, phone } = await threeDevices();
  mac.ws.send(JSON.stringify({ type: "CONTROL_MODE", active: true, target: "phone" }));
  const { udp } = (await nextOfType(phone, "CONTROL_MODE")) as { udp: { token: string; port: number } };
  expect((await nextOfType(mac, "CONTROL_MODE")).udp).toEqual(udp);
  const token = Buffer.from(udp.token, "base64");
  const received: Buffer[] = [];
  const macUdp = await Bun.udpSocket({ socket: { data: () => {} } });
  const phoneUdp = await Bun.udpSocket({ socket: { data: (_s, data) => void received.push(data) } });
  const move = Buffer.concat([token, Buffer.from([0x11, 0, 0, 0, 1, 0, 0, 0, 5, 0, 0, 0, 7])]);

  macUdp.send(move, udp.port, "127.0.0.1");
  expect(new Uint8Array((await phone.next()) as ArrayBuffer)).toEqual(new Uint8Array(move.subarray(16)));

  const hello = Buffer.concat([token, Buffer.from([0x10, 2])]);
  phoneUdp.send(hello, udp.port, "127.0.0.1");
  await Bun.sleep(100);
  expect(received[0]).toEqual(hello);
  macUdp.send(move, udp.port, "127.0.0.1");
  await Bun.sleep(100);
  expect(received[1]).toEqual(move);

  const forged = Buffer.from(move);
  forged[0] ^= 1;
  macUdp.send(forged, udp.port, "127.0.0.1");
  await Bun.sleep(100);
  expect(received.length).toBe(2);
  macUdp.close();
  phoneUdp.close();
});

test("a second controller takes over the target and the first one is told", async () => {
  const { mac, mac2, phone } = await threeDevices();
  mac.ws.send(JSON.stringify({ type: "CONTROL_MODE", active: true, target: "phone" }));
  await nextOfType(phone, "CONTROL_MODE");
  expect(await nextOfType(mac, "CONTROL_MODE")).toMatchObject({ active: true });
  mac2.ws.send(JSON.stringify({ type: "CONTROL_MODE", active: true, target: "phone" }));
  expect(await nextOfType(mac, "CONTROL_MODE")).toMatchObject({ active: false, target: "phone", reason: "taken_over" });
  mac.ws.send(new Uint8Array([0x01, 0, 1, 0, 1]));
  mac2.ws.send(new Uint8Array([0x01, 0, 2, 0, 2]));
  const frames: Uint8Array[] = [];
  for (;;) {
    const frame = await phone.next().catch(() => undefined);
    if (frame === undefined) break;
    if (typeof frame !== "string") frames.push(new Uint8Array(frame));
  }
  expect(frames).toEqual([new Uint8Array([0x01, 0, 2, 0, 2])]);
});

test("the target is released when its controller disconnects", async () => {
  const { mac, phone } = await threeDevices();
  mac.ws.send(JSON.stringify({ type: "CONTROL_MODE", active: true, target: "phone" }));
  await nextOfType(phone, "CONTROL_MODE");
  mac.ws.close();
  expect(await nextOfType(phone, "CONTROL_MODE")).toMatchObject({ active: false, reason: "controller_disconnected" });
});

test("controlling a device that is not connected is refused", async () => {
  const mac = await connect(macToken);
  await nextOfType(mac, "HELLO");
  mac.ws.send(JSON.stringify({ type: "CONTROL_MODE", active: true, target: "phone" }));
  expect(await nextOfType(mac, "CONTROL_MODE")).toMatchObject({ active: false, target: "phone", reason: "target_unavailable" });
});

const fileUrl = (id: string) => `http://127.0.0.1:${hub.port}/v1/files/${id}`;
const auth = (token: string) => ({ Authorization: `Bearer ${token}` });

test("an uploaded file can be downloaded by every device until it expires", async () => {
  const id = crypto.randomUUID();
  const bytes = crypto.getRandomValues(new Uint8Array(3 * 1024 * 1024));
  const upload = await fetch(fileUrl(id), { method: "POST", headers: auth(macToken), body: bytes });
  expect(upload.status).toBe(200);
  const sha256 = new Bun.CryptoHasher("sha256").update(bytes).digest("hex");
  expect(await upload.json()).toEqual({ ok: true, size: bytes.length, sha256 });
  for (const token of [phoneToken, mac2Token]) {
    const download = await fetch(fileUrl(id), { headers: auth(token) });
    expect(new Uint8Array(await download.arrayBuffer())).toEqual(bytes);
  }
});

test("file endpoints require a token and a UUID id", async () => {
  expect((await fetch(fileUrl(crypto.randomUUID()))).status).toBe(401);
  expect((await fetch(fileUrl("..%2Fconfig.json"), { headers: auth(macToken) })).status).toBe(400);
  expect((await fetch(fileUrl("not-a-uuid"), { method: "POST", headers: auth(macToken), body: "x" })).status).toBe(400);
  expect((await fetch(fileUrl(crypto.randomUUID()), { headers: auth(macToken) })).status).toBe(404);
});

test("uploads over 50 MB are refused and leave nothing behind", async () => {
  const id = crypto.randomUUID();
  const response = await fetch(fileUrl(id), { method: "POST", headers: auth(macToken), body: new Uint8Array(50 * 1024 * 1024 + 1) });
  expect(response.status).toBe(413);
  expect((await fetch(fileUrl(id), { headers: auth(phoneToken) })).status).toBe(404);
}, 20_000);

test("uploads do not trigger config reloads", async () => {
  const lines: string[] = [];
  hub.stop();
  hub = startHub({ hostname: "127.0.0.1", port: 0, store, log: (line) => lines.push(line) });
  await Bun.sleep(1200);
  lines.length = 0;
  await fetch(fileUrl(crypto.randomUUID()), { method: "POST", headers: auth(macToken), body: "hello" });
  await Bun.sleep(1200);
  expect(lines.filter((line) => line.startsWith("config reloaded"))).toEqual([]);
});

async function enroll(port: number, label: string, platform: string, scheme = "http") {
  const response = await fetch(`${scheme}://127.0.0.1:${port}/v1/enroll`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ label, platform }),
    tls: { rejectUnauthorized: false },
  } as RequestInit);
  return { status: response.status, body: response.status === 200 ? await response.json() : undefined };
}

test("an approved device enrolls, gets its own token, and the others are told", async () => {
  const mac = await connect(macToken);
  await nextOfType(mac, "HELLO");
  const { status, body } = await enroll(hub.port, "Galaxy Z Fold8", "android");
  expect(status).toBe(200);
  expect(body.deviceId).toBe("galaxy-z-fold8");
  expect((await nextOfType(mac, "DEVICE_JOINED")).device).toEqual({ id: "galaxy-z-fold8", label: "Galaxy Z Fold8", platform: "android" });

  const second = await enroll(hub.port, "Galaxy Z Fold8", "android");
  expect(second.body.deviceId).toBe("galaxy-z-fold8-2");
  expect(second.body.token).not.toBe(body.token);

  const fold = await connect(body.token);
  const hello = await nextOfType(fold, "HELLO");
  expect(hello.deviceId).toBe("galaxy-z-fold8");
  expect(hello.devices.find((d: { id: string }) => d.id === "mac").online).toBe(true);
  expect(hello.devices.find((d: { id: string }) => d.id === "phone").online).toBe(false);
});

test("a Windows PC enrolls and the others see its platform", async () => {
  const mac = await connect(macToken);
  await nextOfType(mac, "HELLO");
  const { status, body } = await enroll(hub.port, "", "windows");
  expect(status).toBe(200);
  expect(body.label).toBe("PC");
  expect((await nextOfType(mac, "DEVICE_JOINED")).device).toEqual({ id: "pc", label: "PC", platform: "windows" });
});

test("enrollment can be closed and rejects malformed requests", async () => {
  expect((await enroll(hub.port, "x", "linux")).status).toBe(400);
  const closedDir = mkdtempSync(join(tmpdir(), "lite-bridge-closed-"));
  const closed = startHub({ hostname: "127.0.0.1", port: 0, store: ConfigStore.inDataDir(closedDir), log: () => {} });
  try {
    expect((await enroll(closed.port, "Mac", "mac")).status).toBe(403);
  } finally {
    closed.stop();
    rmSync(closedDir, { recursive: true, force: true });
  }
});

test("a device can rename itself and remove another device, which is disconnected at once", async () => {
  const mac = await connect(macToken);
  const phone = await connect(phoneToken);
  await nextOfType(mac, "HELLO");
  mac.ws.send(JSON.stringify({ type: "DEVICE_RENAME", label: "작업용 Mac" }));
  const macLabel = (hello: { devices: { id: string; label: string }[] }) => hello.devices.find((d) => d.id === "mac")?.label;
  let renamed = await nextOfType(phone, "HELLO");
  while (macLabel(renamed) !== "작업용 Mac") renamed = await nextOfType(phone, "HELLO");
  expect(macLabel(renamed)).toBe("작업용 Mac");

  mac.ws.send(JSON.stringify({ type: "DEVICE_REMOVE", id: "phone" }));
  expect(await phone.closed).toBe(CLOSE_REVOKED);
  const ids = (hello: { devices: { id: string }[] }) => hello.devices.map((d) => d.id);
  let after = await nextOfType(mac, "HELLO");
  while (ids(after).includes("phone")) after = await nextOfType(mac, "HELLO");
  expect(ids(after)).not.toContain("phone");
  expect((await fetch(`http://127.0.0.1:${hub.port}/v1/ws`, { headers: { Authorization: `Bearer ${phoneToken}` } })).status).toBe(401);
});

test("serves TLS with its own certificate, whose fingerprint clients can pin", async () => {
  const { cert, key } = createSelfSigned("test hub");
  const tlsDir = mkdtempSync(join(tmpdir(), "lite-bridge-tls-"));
  const secure = startHub({ hostname: "127.0.0.1", port: 0, store: ConfigStore.inDataDir(tlsDir), tls: { cert, key }, approve: async () => true, log: () => {} });
  try {
    const { status, body } = await enroll(secure.port, "Mac", "mac", "https");
    expect(status).toBe(200);
    const ws = new WebSocket(`wss://127.0.0.1:${secure.port}/v1/ws`, {
      headers: { Authorization: `Bearer ${body.token}` },
      tls: { rejectUnauthorized: false },
    } as never);
    const hello = await new Promise<string>((resolve, reject) => {
      ws.onmessage = (e) => resolve(e.data as string);
      ws.onerror = reject;
    });
    ws.close();
    expect(JSON.parse(hello).deviceId).toBe("mac");
    expect(fingerprintOf(cert)).toMatch(/^[0-9a-f]{64}$/);
  } finally {
    secure.stop();
    rmSync(tlsDir, { recursive: true, force: true });
  }
});

describe("clipboard kept for a phone whose screen is off", () => {
  const clip = (text: string, extra: Record<string, unknown> = {}) =>
    JSON.stringify({ type: "CLIP_TEXT", id: text, sha256: "x", text, ts: 1, ...extra });

  /** The phone connects once to say it wants missed clips, then goes offline. */
  async function phoneThatWentOffline(mac: Client) {
    const phone = await connect(phoneToken, "?pending=1");
    await nextOfType(mac, "HELLO");
    phone.ws.close();
    await phone.closed;
    await nextOfType(mac, "HELLO");
  }

  test("manual resume drops clips from the pause but preserves later sleep delivery", async () => {
    const mac = await connect(macToken);
    await nextOfType(mac, "HELLO");
    await phoneThatWentOffline(mac);
    mac.ws.send(clip("during pause"));
    await Bun.sleep(50);
    const phone = await connect(phoneToken, "?pending=1&resume=1");
    await nextOfType(phone, "HELLO");
    await expectNothing(nextOfType(phone, "CLIP_TEXT"));
    phone.ws.close();
    await phone.closed;
    mac.ws.send(clip("after resume"));
    await Bun.sleep(50);
    const back = await connect(phoneToken, "?pending=1");
    await nextOfType(back, "HELLO");
    expect((await nextOfType(back, "CLIP_TEXT")).text).toBe("after resume");
  });

  test("delivers only the latest clip after HELLO when the phone reconnects", async () => {
    const mac = await connect(macToken);
    await nextOfType(mac, "HELLO");
    await phoneThatWentOffline(mac);
    mac.ws.send(clip("first"));
    mac.ws.send(clip("second"));
    await Bun.sleep(50);

    const phone = await connect(phoneToken, "?pending=1");
    expect(JSON.parse((await phone.next()) as string).type).toBe("HELLO");
    expect(JSON.parse((await phone.next()) as string)).toMatchObject({ type: "CLIP_TEXT", text: "second", from: "mac" });
    phone.ws.close();
    await phone.closed;

    const again = await connect(phoneToken, "?pending=1");
    await nextOfType(again, "HELLO");
    await expectNothing(nextOfType(again, "CLIP_TEXT"));
  });

  test("keeps nothing for a device that never asked, such as a Mac or an older phone build", async () => {
    const mac = await connect(macToken);
    await nextOfType(mac, "HELLO");
    const phone = await connect(phoneToken);
    await nextOfType(mac, "HELLO");
    phone.ws.close();
    await phone.closed;
    mac.ws.send(clip("lost"));
    await Bun.sleep(50);
    const back = await connect(phoneToken, "?pending=1");
    await nextOfType(back, "HELLO");
    await expectNothing(nextOfType(back, "CLIP_TEXT"));
  });

  test("never keeps OTP codes and honours `to`", async () => {
    const mac = await connect(macToken);
    await nextOfType(mac, "HELLO");
    await phoneThatWentOffline(mac);
    mac.ws.send(JSON.stringify({ type: "OTP_DETECTED", code: "123456", ts: 1 }));
    mac.ws.send(clip("for mac2 only", { to: "mac2" }));
    await Bun.sleep(50);
    const phone = await connect(phoneToken, "?pending=1");
    await nextOfType(phone, "HELLO");
    await expectNothing(phone.next());
  });

  test("the phone's own newer copy replaces what was waiting for it", async () => {
    const mac = await connect(macToken);
    await nextOfType(mac, "HELLO");
    await phoneThatWentOffline(mac);
    mac.ws.send(clip("from mac"));
    await Bun.sleep(50);
    // A short connect-send-close from the phone carries a copy made with the screen off.
    const phone = await connect(phoneToken);
    phone.ws.send(clip("from phone"));
    expect((await nextOfType(mac, "CLIP_TEXT")).text).toBe("from phone");
    phone.ws.close();
    await phone.closed;
    const back = await connect(phoneToken, "?pending=1");
    await nextOfType(back, "HELLO");
    await expectNothing(nextOfType(back, "CLIP_TEXT"));
  });

  test("drops a waiting file offer whose file is gone", async () => {
    const mac = await connect(macToken);
    await nextOfType(mac, "HELLO");
    await phoneThatWentOffline(mac);
    mac.ws.send(JSON.stringify({ type: "CLIP_FILE_OFFER", id: "11111111-2222-3333-4444-555555555555", sha256: "x", filename: "a.png", mimeType: "image/png", size: 1, ts: 1 }));
    await Bun.sleep(50);
    const phone = await connect(phoneToken, "?pending=1");
    await nextOfType(phone, "HELLO");
    await expectNothing(nextOfType(phone, "CLIP_FILE_OFFER"));
  });

  test("delivers a waiting file offer whose file is still on the hub", async () => {
    const mac = await connect(macToken);
    await nextOfType(mac, "HELLO");
    await phoneThatWentOffline(mac);
    const id = "11111111-2222-3333-4444-555555555555";
    const upload = await fetch(fileUrl(id), { method: "POST", headers: { Authorization: `Bearer ${macToken}` }, body: "x" });
    expect(upload.status).toBe(200);
    mac.ws.send(JSON.stringify({ type: "CLIP_FILE_OFFER", id, sha256: "x", filename: "a.png", mimeType: "image/png", size: 1, ts: 1 }));
    await Bun.sleep(50);
    const phone = await connect(phoneToken, "?pending=1");
    await nextOfType(phone, "HELLO");
    expect((await nextOfType(phone, "CLIP_FILE_OFFER")).id).toBe(id);
  });

  test("forgets what waited for a removed device", async () => {
    const mac = await connect(macToken);
    await nextOfType(mac, "HELLO");
    await phoneThatWentOffline(mac);
    mac.ws.send(clip("secret"));
    await Bun.sleep(50);
    store.remove("phone");
    await Bun.sleep(1200);
    const token = store.issueToken("phone", "android", "Phone", false);
    await Bun.sleep(1200);
    const phone = await connect(token, "?pending=1");
    await nextOfType(phone, "HELLO");
    await expectNothing(nextOfType(phone, "CLIP_TEXT"));
  });
});

test("each enrollment needs its own approval, even for a repeated name", async () => {
  let approvals = 0;
  const gated = startHub({ hostname: "127.0.0.1", port: 0, store,
    approve: async () => ++approvals === 2, log: () => {} });
  try {
    const before = store.load().devices.length;
    for (const expected of [403, 200, 403]) {
      expect((await enroll(gated.port, "Laptop", "mac")).status).toBe(expected);
    }
    expect(approvals).toBe(3);
    expect(store.load().devices.length).toBe(before + 1);
  } finally {
    gated.stop();
  }
});
