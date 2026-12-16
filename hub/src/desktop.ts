// Private, parent-owned pipes. The UI never accepts commands over a network port.
import { randomUUID } from "node:crypto";
import { createInterface } from "node:readline";
import { networkInterfaces, homedir } from "node:os";
import { join } from "node:path";
import { isIPv4 } from "node:net";
import { ConfigStore } from "./config";
import { startHub } from "./hub";
import { loadOrCreateTls } from "./tls";

import { writeSync } from "node:fs";
const send = (event: object) => writeSync(1, JSON.stringify(event) + "\n");
let pending: { id: string; finish: (allow: boolean) => void } | undefined;

function approve(label: string, platform: string, ip: string, signal: AbortSignal): Promise<boolean> {
  if (signal.aborted || pending) return Promise.resolve(false);
  const id = randomUUID();
  return new Promise(resolve => {
    const deny = () => finish(false);
    const timer = setTimeout(deny, 55000);
    function finish(allow: boolean) {
      if (pending?.id !== id) return;
      pending = undefined;
      clearTimeout(timer);
      signal.removeEventListener("abort", deny);
      const accepted = allow && !signal.aborted;
      send({ type: "closed", id, accepted });
      resolve(accepted);
    }
    pending = { id, finish };
    signal.addEventListener("abort", deny, { once: true });
    send({ type: "request", id, label, platform, ip });
  });
}

function tailIP(ip: string) {
  const [a,b] = ip.split(".");
  return isIPv4(ip) && a === "100" && Number(b) >= 64 && Number(b) <= 127;
}

export function detect(nics = networkInterfaces()) {
  const matches = new Set<string>();
  for (const [name, entries] of Object.entries(nics)) {
    if (!entries) continue;
    const tunnel = /^utun\d+$/.test(name) && entries.some(e => e.address.startsWith("fd7a:115c:a1e0:"));
    if (!tunnel && !/^tailscale$/i.test(name)) continue;
    for (const e of entries) if (tailIP(e.address)) matches.add(e.address);
  }
  return matches.size === 1 ? [...matches][0] : undefined;
}

async function hostIP() {
  const found = detect();
  if (found) return found;
  const exe = process.platform === "win32"
    ? join(process.env.ProgramFiles!, "Tailscale", "tailscale.exe")
    : "/Applications/Tailscale.app/Contents/MacOS/Tailscale";
  const task = Bun.spawn([exe, "ip", "-4"], { stdin: "ignore", stdout: "pipe", stderr: "ignore", windowsHide: true });
  const timer = setTimeout(() => task.kill(), 5000);
  try {
    const ip = (await new Response(task.stdout).text()).trim();
    if (await task.exited === 0 && tailIP(ip)) return ip;
  } finally { clearTimeout(timer); }
}

export async function run(data: string, getIP = hostIP, port = 18420) {
  const input = createInterface({ input: process.stdin, terminal: false });
  input.on("line", line => {
    try {
      const answer = JSON.parse(line);
      if (pending && answer.id === pending.id) pending.finish(answer.allow === true);
    } catch { /* Ignore malformed responses. */ }
  });
  input.once("close", () => process.exit(0));
  let hub: ReturnType<typeof startHub> | undefined;
  let bound: string | undefined;
  for (;;) {
    const ip = await getIP().catch(() => undefined);
    if (!hub || ip !== bound) {
      pending?.finish(false);
      hub?.stop();
      hub = undefined;
      bound = undefined;
      if (!ip) send({ type: "status", message: "Waiting for Tailscale. Sign in on this computer." });
      else try {
        const tls = loadOrCreateTls(data);
        hub = startHub({ hostname: ip, port, store: ConfigStore.inDataDir(data), tls, approve, log: () => {} });
        bound = ip;
        send({ type: "ready", address: ip + ":" + hub.port, fingerprint: tls.fingerprint });
      } catch (e: any) {
        send({ type: "status", message: e?.code === "EADDRINUSE"
          ? "Port 18420 is busy. Close the old LiteBridge Hub. Retrying…"
          : "Cannot start the hub. Close any old hub and check Tailscale and folder permissions. Retrying…" });
      }
    }
    await Bun.sleep(8000);
  }
}
if (import.meta.main) {
  const data = process.platform === "win32" ? join(process.env.LOCALAPPDATA!, "LiteBridgeHub", "data")
    : join(homedir(), ".lite-bridge");
  await run(data);
}
