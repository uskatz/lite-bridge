import type { Server, ServerWebSocket } from "bun";
import { randomBytes } from "node:crypto";
import { mkdirSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { ConfigError, ConfigStore, hashToken, isPlatform, PLATFORMS, type Device, type HubConfig } from "./config";
import { FileStore } from "./files";

const RELAYED_TYPES = new Set<unknown>(["CLIP_TEXT", "CLIP_FILE_OFFER", "OTP_DETECTED", "CONTROL_MODE"]);
export const PROTOCOL_VERSION = 2;
const MAX_TEXT_FRAME = 1024 * 1024;
/**
 * Seconds of silence before the hub drops a socket. Phones ping every 270 s once a HELLO tells them
 * the hub waits this long, so the radio wakes less than once every four minutes.
 */
export const IDLE_TIMEOUT_S = 360;
/** Clipboard frames kept for a phone that is offline; only the latest one per device is kept. */
const PENDING_TYPES = new Set<unknown>(["CLIP_TEXT", "CLIP_FILE_OFFER"]);

/** `pending`: the device asked for the clipboard it missed while offline (`/v1/ws?pending=1`). */
type Session = { device: Device; pending: boolean; discardPending: boolean };
type Socket = ServerWebSocket<Session>;

export const CLOSE_REPLACED = 4000;
export const CLOSE_REVOKED = 4401;

export type HubOptions = {
  hostname: string;
  port: number;
  store: ConfigStore;
  /** PEM certificate and key; without them the hub serves plain HTTP (tests only). */
  tls?: { cert: string; key: string };
  /** Without a local approver new devices cannot join. */
  approve?: (label: string, platform: string, peer: string, signal: AbortSignal) => Promise<boolean>;
  log?: (line: string) => void;
};

export function startHub({ hostname, port, store, tls, approve, log = console.log }: HubOptions) {
  let config = store.load();
  let byHash = indexByHash(config);
  const sockets = new Map<string, Socket>();

  const authenticate = (request: Request): Device | undefined => {
    const match = /^Bearer (\S+)$/.exec(request.headers.get("authorization") ?? "");
    return match ? byHash.get(hashToken(match[1]!)) : undefined;
  };

  const peersOf = (self: Device) =>
    [...sockets.values()]
      .map((s) => s.data.device)
      .filter((d) => d.id !== self.id)
      .map(({ id, label, platform }) => ({ id, label, platform }));

  /** Every registered device with whether it is connected now, for the settings screens. */
  const deviceList = () =>
    config.devices.map(({ id, label, platform }) => ({ id, label, platform, online: sockets.has(id) }));

  const announce = () => {
    const devices = deviceList();
    for (const socket of sockets.values()) {
      const self = socket.data.device;
      socket.send(JSON.stringify({
        type: "HELLO", protocol: PROTOCOL_VERSION, deviceId: self.id, peers: peersOf(self), devices, idleTimeout: IDLE_TIMEOUT_S,
      }));
    }
  };

  const sendTo = (id: string, payload: string | Uint8Array) => sockets.get(id)?.send(payload);

  /**
   * A phone closes its socket while the screen is off. Devices that asked for it get the latest
   * clipboard frame they missed when they reconnect. In memory only, and never older than a
   * clipboard file lives, so an offer never points at a deleted file.
   */
  const pendingCapable = new Set<string>();
  const pending = new Map<string, { payload: string; at: number; fileId?: string }>();

  const keepForOffline = (from: Device, frame: Record<string, unknown>, payload: string) => {
    if (!PENDING_TYPES.has(frame.type)) return;
    // The sender's own clipboard is now newer than anything waiting for it.
    pending.delete(from.id);
    const named = frame.to === undefined ? undefined : typeof frame.to === "string" ? [frame.to] : Array.isArray(frame.to) ? frame.to : [];
    const fileId = frame.type === "CLIP_FILE_OFFER" && typeof frame.id === "string" ? frame.id : undefined;
    for (const id of pendingCapable) {
      if (id === from.id || sockets.has(id) || (named && !named.includes(id))) continue;
      pending.set(id, { payload, at: Date.now(), ...(fileId ? { fileId } : {}) });
    }
  };

  const deliverPending = (socket: Socket) => {
    const { device } = socket.data;
    const item = pending.get(device.id);
    pending.delete(device.id);
    if (!item || Date.now() - item.at >= FileStore.TTL_MS) return;
    if (item.fileId !== undefined && !files.has(item.fileId)) return;
    socket.send(item.payload);
  };

  /** Input routes: controller device id -> the one device it is controlling. */
  const routes = new Map<string, string>();

  /**
   * Mouse movement may also travel as UDP datagrams on the hub's port, so a late packet on a mobile
   * network does not hold up the ones behind it. Each route gets a random token; the hub relays only
   * datagrams that carry a live token and learns each side's address from its hello.
   */
  type UdpRoute = { controller: string; target: string; addresses: Map<number, { address: string; port: number }> };
  const udpRoutes = new Map<string, UdpRoute>();
  const udpTokenOf = new Map<string, string>(); // controller id -> token (hex)
  let udp: Bun.udp.Socket<"buffer"> | undefined;

  const controlFrame = (from: string, target: string, active: boolean, reason?: string, token?: string) =>
    JSON.stringify({
      type: "CONTROL_MODE", active, target, from,
      ...(reason ? { reason } : {}),
      ...(token && udp ? { udp: { token: Buffer.from(token, "hex").toString("base64"), port: udp.port } } : {}),
    });

  const endRoute = (controller: string, reason: string) => {
    const target = routes.get(controller);
    if (target === undefined) return;
    routes.delete(controller);
    const token = udpTokenOf.get(controller);
    if (token) udpRoutes.delete(token);
    udpTokenOf.delete(controller);
    sendTo(target, controlFrame(controller, target, false, reason));
    sendTo(controller, controlFrame(target, target, false, reason));
  };

  const handleControl = (from: Device, frame: { active?: unknown; target?: unknown }) => {
    if (typeof frame.target !== "string" || typeof frame.active !== "boolean") return;
    const target = frame.target;
    if (!frame.active) {
      if (routes.get(from.id) === target) endRoute(from.id, "stopped");
      return;
    }
    if (target === from.id || !sockets.has(target)) {
      sendTo(from.id, controlFrame(target, target, false, "target_unavailable"));
      return;
    }
    if (routes.get(from.id) !== target) endRoute(from.id, "switched");
    for (const [controller, controlled] of routes) {
      if (controlled === target && controller !== from.id) endRoute(controller, "taken_over");
    }
    routes.set(from.id, target);
    const token = randomBytes(UDP_TOKEN_BYTES).toString("hex");
    udpTokenOf.set(from.id, token);
    udpRoutes.set(token, { controller: from.id, target, addresses: new Map() });
    sendTo(target, controlFrame(from.id, target, true, undefined, token));
    sendTo(from.id, controlFrame(target, target, true, undefined, token));
  };

  /** Datagram: token (16 bytes), kind, body. Hello (role byte: 1 controller, 2 target) is echoed as the ack. */
  const handleDatagram = (data: Buffer, port: number, address: string) => {
    if (data.length < UDP_TOKEN_BYTES + 1) return;
    const route = udpRoutes.get(data.subarray(0, UDP_TOKEN_BYTES).toString("hex"));
    if (!route) return;
    const kind = data[UDP_TOKEN_BYTES];
    if (kind === UDP_HELLO && data.length === UDP_TOKEN_BYTES + 2) {
      route.addresses.set(data[UDP_TOKEN_BYTES + 1]!, { address, port });
      udp?.send(data, port, address);
      return;
    }
    if (kind !== UDP_MOVE) return;
    const target = route.addresses.get(UDP_ROLE_TARGET);
    // Until the phone's hello arrives, its movement goes over its WebSocket instead.
    if (target) udp?.send(data, target.port, target.address);
    else sendTo(route.target, data.subarray(UDP_TOKEN_BYTES));
  };

  /** Binary input goes to the controlled device; anything that device sends back goes to its controller. */
  const relayInput = (from: Device, payload: Uint8Array) => {
    const target = routes.get(from.id);
    if (target !== undefined) return void sendTo(target, payload);
    for (const [controller, controlled] of routes) {
      if (controlled === from.id) return void sendTo(controller, payload);
    }
  };

  /** `to` limits delivery to the named devices; without it every other connected device receives the frame. */
  const recipients = (from: Device, to: unknown): string[] | undefined => {
    const others = [...sockets.keys()].filter((id) => id !== from.id);
    if (to === undefined) return others;
    const named = typeof to === "string" ? [to] : Array.isArray(to) && to.every((id) => typeof id === "string") ? (to as string[]) : undefined;
    return named && others.filter((id) => named.includes(id));
  };

  const reload = () => {
    let next: HubConfig;
    try {
      next = store.load();
    } catch (error) {
      log(`config reload failed, keeping previous devices: ${(error as Error).message}`);
      return;
    }
    config = next;
    byHash = indexByHash(next);
    configStamp = stampOf(store.path);
    for (const id of pendingCapable) {
      if (next.devices.some((d) => d.id === id)) continue;
      pendingCapable.delete(id);
      pending.delete(id);
    }
    for (const socket of sockets.values()) {
      const current = byHash.get(socket.data.device.tokenSha256);
      if (!current) socket.close(CLOSE_REVOKED, "token revoked");
      else socket.data.device = current;
    }
    log(`config reloaded: ${next.devices.length} device(s)`);
    announce();
  };

  let awaitingApproval = false;
  const enroll = async (request: Request, peer: string) => {
    if (!approve || !peer) return new Response("enrollment closed", { status: 403 });
    let body: { label?: unknown; platform?: unknown };
    try {
      body = await request.json();
    } catch {
      return new Response("invalid json", { status: 400 });
    }
    if (!body || !isPlatform(body.platform) || typeof body.label !== "string") {
      return new Response(`label and platform (${PLATFORMS.join("|")}) required`, { status: 400 });
    }
    const label = body.label.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, "").trim().slice(0, 80);
    if (awaitingApproval) return new Response("another request is pending", { status: 409 });
    awaitingApproval = true;
    try {
      const accepted = await approve(label, body.platform, peer, request.signal);
      if (!accepted || request.signal.aborted) return new Response("not approved", { status: 403 });
    } catch {
      return new Response("approval unavailable", { status: 403 });
    } finally {
      awaitingApproval = false;
    }
    const { device, token } = store.enroll(label, body.platform);
    log(`enrolled: ${device.id} (${device.platform})`);
    reload();
    const joined = JSON.stringify({ type: "DEVICE_JOINED", device: { id: device.id, label: device.label, platform: device.platform } });
    for (const socket of sockets.values()) socket.send(joined);
    return Response.json({ protocol: PROTOCOL_VERSION, deviceId: device.id, label: device.label, token });
  };

  /** Device management from any connected device: rename itself, or remove a device (itself included). */
  const handleManagement = (from: Device, frame: { type?: unknown; id?: unknown; label?: unknown }) => {
    try {
      if (frame.type === "DEVICE_RENAME" && typeof frame.label === "string") store.rename(from.id, frame.label);
      else if (frame.type === "DEVICE_REMOVE" && typeof frame.id === "string") store.remove(frame.id);
      else return;
    } catch (error) {
      if (!(error instanceof ConfigError)) throw error;
      return;
    }
    log(`${String(frame.type).toLowerCase()} by ${from.id}`);
    reload();
  };

  // Polling the file's stamp behaves the same on macOS, Linux, Docker volumes and network mounts,
  // where fs.watch drops or renames events.
  mkdirSync(dirname(store.path), { recursive: true, mode: 0o700 });
  let configStamp = stampOf(store.path);
  const configPoller = setInterval(() => {
    const stamp = stampOf(store.path);
    if (stamp === configStamp) return;
    configStamp = stamp;
    reload();
  }, 1000);
  const files = new FileStore(join(dirname(store.path), "files"));

  Bun.udpSocket<"buffer">({
    hostname,
    port,
    socket: { data: (_socket, data, port, address) => handleDatagram(data, port, address) },
  }).then(
    (socket) => {
      udp = socket;
    },
    (error) => log(`udp input relay unavailable: ${(error as Error).message}`),
  );

  const server: Server<Session> = Bun.serve<Session, never>({
    hostname,
    port,
    ...(tls ? { tls } : {}),
    maxRequestBodySize: FileStore.MAX_BYTES + 1024,
    async fetch(request, server) {
      const url = new URL(request.url);
      if (url.pathname === "/health") return Response.json({ ok: true, protocol: PROTOCOL_VERSION });
      if (url.pathname === "/v1/enroll" && request.method === "POST") {
        server.timeout(request, 75);
        return enroll(request, server.requestIP(request)?.address ?? "");
      }
      const device = authenticate(request);
      const fileId = /^\/v1\/files\/([^/]+)$/.exec(url.pathname)?.[1];
      if (url.pathname !== "/v1/ws" && fileId === undefined) return new Response("not found", { status: 404 });
      if (!device) return new Response("unauthorized", { status: 401 });
      if (fileId !== undefined) {
        if (request.method === "POST") return files.upload(fileId, request);
        if (request.method === "GET") return files.download(fileId);
        return new Response("method not allowed", { status: 405 });
      }
      if (server.upgrade(request, { data: { device, pending: url.searchParams.get("pending") === "1", discardPending: url.searchParams.get("resume") === "1" } })) return undefined;
      return new Response("websocket upgrade required", { status: 426 });
    },
    websocket: {
      maxPayloadLength: MAX_TEXT_FRAME,
      idleTimeout: IDLE_TIMEOUT_S,
      sendPings: false,
      perMessageDeflate: false,
      open(socket) {
        const { device } = socket.data;
        sockets.get(device.id)?.close(CLOSE_REPLACED, "replaced by a new connection");
        sockets.set(device.id, socket);
        log(`connected: ${device.id}`);
        announce();
        // A phone's short send-only connect leaves this off, so a stale clip never lands on top of its newer copy.
        if (socket.data.discardPending) pending.delete(device.id);
        if (socket.data.pending) {
          pendingCapable.add(device.id);
          deliverPending(socket);
        }
      },
      message(socket, message) {
        const { device } = socket.data;
        if (typeof message !== "string") return relayInput(device, message);
        let frame: Record<string, unknown>;
        try {
          frame = JSON.parse(message);
        } catch {
          return;
        }
        if (!frame || typeof frame !== "object") return;
        if (frame.type === "DEVICE_RENAME" || frame.type === "DEVICE_REMOVE") return handleManagement(device, frame);
        if (!RELAYED_TYPES.has(frame.type as string)) return;
        if (frame.type === "CONTROL_MODE") return handleControl(device, frame);
        const targets = recipients(device, frame.to);
        if (!targets) return;
        const { to: _to, ...rest } = frame;
        const payload = JSON.stringify({ ...rest, from: device.id });
        for (const id of targets) sendTo(id, payload);
        keepForOffline(device, frame, payload);
      },
      close(socket, code) {
        const { device } = socket.data;
        if (sockets.get(device.id) !== socket) return;
        sockets.delete(device.id);
        endRoute(device.id, "controller_disconnected");
        for (const [controller, controlled] of routes) {
          if (controlled === device.id) endRoute(controller, "target_disconnected");
        }
        log(`disconnected: ${device.id} (${code})`);
        announce();
      },
    },
  });

  return {
    port: server.port,
    stop() {
      clearInterval(configPoller);
      udp?.close();
      files.close();
      server.stop(true);
    },
  };
}

const UDP_TOKEN_BYTES = 16;
const UDP_HELLO = 0x10;
const UDP_MOVE = 0x11;
const UDP_ROLE_TARGET = 2;

function indexByHash(config: HubConfig) {
  return new Map(config.devices.map((d) => [d.tokenSha256, d] as const));
}

function stampOf(path: string) {
  try {
    const { mtimeMs, size, ino } = statSync(path);
    return `${mtimeMs}:${size}:${ino}`;
  } catch {
    return "missing";
  }
}
