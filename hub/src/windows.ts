import { randomInt } from "node:crypto";
import { createInterface } from "node:readline";

import { join } from "node:path";
import { isIPv4 } from "node:net";
import { ConfigStore } from "./config";
import { startHub } from "./hub";
import { loadOrCreateTls } from "./tls";

export function address(status: any): string | undefined {
  if (status?.BackendState !== "Running" || !Array.isArray(status.TailscaleIPs)) return;
  return status.TailscaleIPs.find((ip: unknown) => {
    if (typeof ip !== "string" || !isIPv4(ip)) return false;
    const [first, second] = ip.split(".");
    return first === "100" && Number(second) >= 64 && Number(second) < 128;
  });
}

async function currentIP() {
  const exe = join(process.env.ProgramFiles!, "Tailscale", "tailscale.exe");
  const task = Bun.spawn([exe, "status", "--json"], { stdout: "pipe", stderr: "ignore", windowsHide: true });
  const timer = setTimeout(() => task.kill(), 6000);
  try {
    const output = await new Response(task.stdout).text();
    return await task.exited === 0 ? address(JSON.parse(output)) : undefined;
  } finally { clearTimeout(timer); }
}

let reply: ((line: string) => void) | undefined;
function listen() {
  const input = createInterface({ input: process.stdin, terminal: false });
  input.on("line", line => reply?.(line.trim()));
}

// No device input is evaluated as PowerShell. The popup defaults to No.
const dialog = `
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$nl = [Environment]::NewLine
$msg = 'Allow this device to sync clipboard contents and verification codes?' + $nl + $nl + 'Device: ' + $env:LB_DEVICE + $nl + 'Platform: ' + $env:LB_OS + $nl + 'Tailscale IP: ' + $env:LB_IP + $nl + $nl + 'Verify the IP in Tailscale. Only approve a request you started.'
$answer = [System.Windows.Forms.MessageBox]::Show($msg, 'LiteBridge Hub - New device', [System.Windows.Forms.MessageBoxButtons]::YesNo, [System.Windows.Forms.MessageBoxIcon]::Question, [System.Windows.Forms.MessageBoxDefaultButton]::Button2, [System.Windows.Forms.MessageBoxOptions]::DefaultDesktopOnly)
if ($answer -eq [System.Windows.Forms.DialogResult]::Yes) { exit 0 }
exit 2`;

export async function approve(label: string, platform: string, peer: string, signal: AbortSignal) {
  if (signal.aborted || reply) return false;
  const code = String(randomInt(100000, 1000000));
  const name = label.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, "").slice(0,80) || "(unnamed)";
  console.log("\nNEW REQUEST:", JSON.stringify(name), platform, "from", peer);
  console.log("Check the IP in Tailscale before allowing access to clipboard and verification codes.");
  console.log("Use the popup or type", code, "here and press Enter to approve. Type NO to deny. Expires in 55 seconds.");
  return new Promise<boolean>(resolve => {
    let done = false;
    let closePopup: (() => void) | undefined;
    const finish = (allowed: boolean) => {
      if (done) return;
      done = true;
      reply = undefined;
      clearTimeout(timer);
      signal.removeEventListener("abort", deny);
      closePopup?.();
      console.log(allowed ? "Approved." : "Denied, disconnected or timed out.");
      resolve(allowed && !signal.aborted);
    };
    const deny = () => finish(false);
    const timer = setTimeout(deny, 55000);
    signal.addEventListener("abort", deny, { once: true });
    reply = line => {
      if (line === code) finish(true);
      else if (line.toUpperCase() === "NO") deny();
      else console.log("Enter the number above or NO.");
    };
    const fallback = () => { if (!done) console.log("Popup unavailable. Use the number above in this window."); };
    try {
      const shell = join(process.env.SystemRoot!, "System32", "WindowsPowerShell", "v1.0", "powershell.exe");
      const task = Bun.spawn([shell, "-NoProfile", "-NonInteractive", "-Command", dialog], {
        env: { ...process.env, LB_DEVICE: name, LB_OS: platform, LB_IP: peer },
        stdin: "ignore", stdout: "ignore", stderr: "ignore", windowsHide: true,
      });
      closePopup = () => { if (task.exitCode === null) try { task.kill(); } catch {} };
      task.exited.then(status => {
        if (status === 0) finish(true);
        else if (status === 2) deny();
        else fallback();
      }, fallback);
    } catch { fallback(); }
  });
}
async function run() {
  listen();
  const data = join(process.env.LOCALAPPDATA!, "LiteBridgeHub", "data");
  let active: ReturnType<typeof startHub> | undefined;
  let bound: string | undefined;
  console.log("LiteBridge Hub - minimize this window to keep sharing. Close it to stop.");
  console.log("Looking for Tailscale...");
  for (;;) {
    const ip = await currentIP().catch(() => undefined);
    if (!active || ip !== bound) {
      active?.stop();
      active = undefined;
      bound = undefined;
      if (!ip) console.log("Waiting for Tailscale. Install it in Program Files and sign in.");
      else try {
        const tls = loadOrCreateTls(data);
        active = startHub({ hostname: ip, port: 18420, store: ConfigStore.inDataDir(data), tls, approve });
        bound = ip;
        console.log("Certificate SHA-256:", tls.fingerprint);
        console.log("HUB ADDRESS:", ip, "  (enter this on all devices, including this PC)");
        console.log("Click Connect on your device. Watch this window for NEW REQUEST.");
        console.log("If nothing appears, check Tailscale and Windows Firewall for TCP 18420.");
      } catch (error) {
        console.error("Could not start. Check for another hub on port 18420. Retrying.", error);
      }
    }
    await Bun.sleep(15000);
  }
}
if (import.meta.main) await run();
