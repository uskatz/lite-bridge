//! Lifecycle of the private hub worker. Only this window owns its input pipe.
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, mpsc};
use serde_json::{Value, json};

pub(super) struct Host {
    pub role: String,
    pub address: String,
    pub status: String,
    pub request: Option<Value>,
    child: Option<Child>,
    events: Option<mpsc::Receiver<Value>>,
    show: Arc<dyn Fn() + Send + Sync>,
}

fn folder() -> std::path::PathBuf {
    dirs::data_local_dir().expect("local app data").join("LiteBridgeHub")
}

impl Host {
    pub fn new(show: Arc<dyn Fn() + Send + Sync>) -> Self {
        let mut host = Self {
            role: String::new(), address: String::new(), status: String::new(),
            request: None, child: None, events: None, show,
        };
        let role = std::fs::read_to_string(folder().join("role")).unwrap_or_default();
        if role == "host" { host.role = role; host.start(); }
        else if role == "client" { host.role = "client".into(); }
        host
    }

    pub fn choose(&mut self, role: &str) {
        if std::fs::create_dir_all(folder()).and_then(|_| std::fs::write(folder().join("role"), role)).is_err() {
            self.status = "Cannot save the role. Check your local app data folder.".into();
            return;
        }
        self.stop();
        self.role = role.into();
        self.status.clear();
        if role == "host" { self.start(); }
    }

    fn stop(&mut self) {
        self.events = None;
        self.address.clear();
        self.request = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn start(&mut self) {
        self.stop();
        self.status = "Starting the hub…".into();
        if let Err(e) = self.spawn() {
            self.status = format!("Could not start the hub. {e}");
        }
    }

    fn spawn(&mut self) -> std::io::Result<()> {
        use std::fs;
        let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/desktop.bin")).as_slice();
        if bytes.is_empty() { return Err(std::io::Error::other("This build has no bundled hub.")); }
        let dir = folder();
        fs::create_dir_all(&dir)?;
        let exe = dir.join("LiteBridge-Engine.exe");
        if fs::read(&exe).ok().as_deref() != Some(bytes) {
            let tmp = dir.join(format!("{}.tmp", uuid::Uuid::new_v4()));
            fs::write(&tmp, bytes)?;
            fs::rename(&tmp, &exe)?;
        }
        let mut cmd = Command::new(exe);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.current_dir(dir).stdin(Stdio::piped()).stdout(Stdio::piped())
            .stderr(Stdio::null()).spawn()?;
        let output = child.stdout.take().unwrap();
        let (tx, rx) = mpsc::channel();
        self.child = Some(child);
        self.events = Some(rx);
        let show = self.show.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                let Ok(value) = serde_json::from_str::<Value>(&line) else { continue };
                let alert = value["type"] == "request";
                if tx.send(value).is_err() { break; }
                if alert { show(); }
            }
            let _ = tx.send(json!({"type":"exit"}));
        });
        Ok(())
    }

    pub fn poll(&mut self) -> bool {
        let mut focus = false;
        while let Some(v) = self.events.as_ref().and_then(|rx| rx.try_recv().ok()) {
            match v["type"].as_str().unwrap_or("") {
                "ready" => {
                    self.address = v["address"].as_str().unwrap_or_default().to_owned();
                    self.status = "Online · Enter this address on your other devices.".into();
                }
                "status" => {
                    self.address.clear();
                    self.status = v["message"].as_str().unwrap_or_default().into();
                }
                "request" => { self.request = Some(v); focus = true; }
                "closed" => {
                    self.request = None;
                    self.status = if v["accepted"] == true { "Device approved." } else { "Request declined or expired." }.into();
                }
                "exit" => { self.stop(); self.status = "Hub stopped. Click Retry to restart.".into(); }
                _ => {}
            }
        }
        focus
    }

    pub fn decide(&mut self, allow: bool) {
        if let Some(v) = self.request.take() {
            let msg = json!({"id":v["id"],"allow":allow});
            if let Some(input) = self.child.as_mut().and_then(|p| p.stdin.as_mut()) {
                if writeln!(input, "{msg}").is_err() { self.status = "Hub unavailable. Retry pairing.".into(); }
            }
        }
    }
}
impl Drop for Host { fn drop(&mut self) { self.stop(); } }
