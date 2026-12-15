//! The app's state and every action the tray and the settings window ask for. One task owns it;
//! everything else talks to it through `Msg` and reads the published `Model`.

use super::clipboard::{self, ClipCommand, ClipEvent, Copied, Gate};
use super::prefs::{self, Features, Prefs};
use crate::core::capture::{CaptureConfig, Emit, MoveBatcher, MoveOut};
use crate::core::echo::EchoGuard;
use crate::core::frames::{self, DeviceInfo, FileOfferOut, Inbound, Outbound};
use crate::core::keys::{PhoneAction, Shortcut};
use crate::core::packets::{self, Returned};
use crate::core::updates::{AppVersion, AvailableUpdate, update_from_latest};
use crate::net::HubLink;
use crate::net::http::{self, PreparedFile};
use crate::net::hub::{self, HubCommand, HubEvent, HubHandle, HubState};
use crate::net::tls::Pin;
use crate::net::udp::UdpMoves;
use crate::platform::{self, Input, InputCommand, InputEvent};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{self, UnboundedSender};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordTarget {
    Toggle,
    Language,
    Phone(PhoneAction),
}

#[derive(Debug)]
pub enum Action {
    Enroll { address: String, name: String },
    Forget,
    Rename(String),
    Remove(String),
    Reconnect,
    SetFeatures(Features),
    TogglePaused,
    ToggleControl,
    Control(String),
    SetPreferredTarget(Option<String>),
    SetUdp(bool),
    Record(RecordTarget),
    CancelRecord,
    Unbind(PhoneAction),
    SetAutostart(bool),
    SetAutoUpdate(bool),
    CheckUpdate,
    OpenUpdatePage,
    OpenDownloads,
    Quit,
}

#[derive(Debug)]
pub enum Msg {
    Hub(HubEvent),
    Input(InputEvent),
    Clip(ClipEvent),
    Ui(Action),
    Enrolled(Result<HubLink, String>),
    Notify(String, String),
    UpdateChecked {
        update: Option<AvailableUpdate>,
        error: Option<String>,
        manual: bool,
    },
    UdpOpened {
        route: u32,
        moves: Option<UdpMoves>,
    },
    FlushMoves,
    Probe(u32),
}

impl std::fmt::Debug for UdpMoves {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("UdpMoves")
    }
}

/// What the tray and the settings window show.
#[derive(Clone, Debug)]
pub struct Model {
    pub link: Option<HubLink>,
    pub state: HubState,
    /// Every device on the hub, this PC included, from the latest HELLO.
    pub devices: Vec<DeviceInfo>,
    pub prefs: Prefs,
    pub paused: bool,
    pub controlling: Option<DeviceInfo>,
    /// Round trips of input probes during the latest control session, in milliseconds.
    pub round_trips: Vec<f64>,
    /// How evenly movement reached the phone in the latest session: moves, gaps over 30 and 100 ms, longest gap.
    pub arrivals: Option<(u32, u16, u16, u16)>,
    pub enrolling: bool,
    pub enroll_error: Option<String>,
    pub recording: Option<RecordTarget>,
    pub shortcut_error: Option<String>,
    pub hotkey_error: Option<String>,
    pub control_error: Option<String>,
    pub autostart: bool,
    pub update: Option<AvailableUpdate>,
    pub update_status: String,
    pub default_name: String,
}

impl Model {
    pub fn this_device(&self) -> Option<&DeviceInfo> {
        self.devices
            .iter()
            .find(|d| Some(&d.id) == self.link.as_ref().map(|l| &l.device_id))
    }

    pub fn other_devices(&self) -> Vec<DeviceInfo> {
        self.devices
            .iter()
            .filter(|d| Some(&d.id) != self.link.as_ref().map(|l| &l.device_id))
            .cloned()
            .collect()
    }

    pub fn phones(&self) -> Vec<DeviceInfo> {
        self.other_devices()
            .into_iter()
            .filter(DeviceInfo::is_phone)
            .collect()
    }

    pub fn control_target(&self) -> Option<DeviceInfo> {
        frames::control_target(&self.other_devices(), self.prefs.control_target.as_deref()).cloned()
    }

    pub fn status_text(&self) -> String {
        match &self.state {
            HubState::NotConfigured => "Hub not configured".into(),
            HubState::Connecting => "Connecting…".into(),
            HubState::Connected { peers } if peers.is_empty() => "Connected · No other devices".into(),
            HubState::Connected { peers } => format!(
                "Connected: {}",
                peers
                    .iter()
                    .map(|p| p.label.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            HubState::Waiting { reason } => format!("Waiting to reconnect: {reason}"),
            HubState::Stopped(stop) => stop.message(),
        }
    }

    pub fn latency_summary(&self) -> Option<String> {
        if self.round_trips.is_empty() {
            return None;
        }
        let mut sorted = self.round_trips.clone();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let median = sorted[sorted.len() / 2];
        let mut text = format!(
            "Round trip {median:.0} ms (max {:.0} ms)",
            sorted[sorted.len() - 1]
        );
        if let Some((moves, over30, over100, longest)) = self.arrivals {
            text += &format!(
                " · {moves} moves, {over30} pauses over 30 ms, {over100} over 100 ms, longest {longest} ms"
            );
        }
        Some(text)
    }
}

pub struct Shared {
    pub model: Mutex<Model>,
    /// Wakes the window and tray after the model changes.
    pub repaint: Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl Shared {
    pub fn snapshot(&self) -> Model {
        self.model.lock().unwrap().clone()
    }
}

const MOVE_INTERVAL: Duration = Duration::from_millis(8);

struct Bridge {
    shared: Arc<Shared>,
    tx: UnboundedSender<Msg>,
    hub: HubHandle,
    input: Input,
    clipboard: std::sync::mpsc::Sender<ClipCommand>,
    gate: Arc<Mutex<Gate>>,
    transfers: tokio::task::JoinSet<()>,
    http: Option<reqwest::Client>,
    echo: EchoGuard,
    m: Model,
    batcher: MoveBatcher,
    udp: Option<UdpMoves>,
    /// Counts control routes, so a UDP relay or probe meant for an earlier phone is dropped.
    route: u32,
    last_move_sent: Instant,
    flush_scheduled: bool,
    probe_clock: Instant,
    notified_update: Option<AppVersion>,
}

pub fn start(shared: Arc<Shared>) -> UnboundedSender<Msg> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let (hub_tx, hub_rx) = mpsc::unbounded_channel();
    let (input_tx, input_rx) = mpsc::unbounded_channel();
    let (clip_tx, clip_rx) = mpsc::unbounded_channel();
    forward(hub_rx, tx.clone(), Msg::Hub);
    forward(input_rx, tx.clone(), Msg::Input);
    forward(clip_rx, tx.clone(), Msg::Clip);

    let prefs = Prefs::load();
    let link = prefs::load_link();
    let gate = Arc::new(Mutex::new(Gate {
        features: prefs.features,
        paused: false,
    }));
    clipboard::prune_cache();
    let model = shared.snapshot();
    let mut bridge = Bridge {
        shared,
        tx: tx.clone(),
        hub: hub::spawn(hub_tx),
        input: Input::start(input_tx),
        clipboard: clipboard::spawn(clip_tx, gate.clone()),
        gate,
        transfers: tokio::task::JoinSet::new(),
        http: link
            .as_ref()
            .map(|l| http::hub_client(&Pin::new(Some(l.fingerprint.clone())))),
        echo: EchoGuard::default(),
        m: Model {
            link: link.clone(),
            prefs,
            autostart: platform::autostart_enabled(),
            ..model
        },
        batcher: MoveBatcher::default(),
        udp: None,
        route: 0,
        last_move_sent: Instant::now(),
        flush_scheduled: false,
        probe_clock: Instant::now(),
        notified_update: None,
    };
    bridge.hub.send(HubCommand::Configure(link));
    bridge
        .input
        .send(InputCommand::SetHotkey(bridge.m.prefs.toggle_shortcut));
    bridge.enable_autostart_once();
    bridge.schedule_update_checks();
    bridge.publish();
    tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            bridge.handle(msg);
            bridge.publish();
        }
    });
    tx
}

fn forward<T: Send + 'static>(
    mut rx: mpsc::UnboundedReceiver<T>,
    tx: UnboundedSender<Msg>,
    wrap: fn(T) -> Msg,
) {
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            let _ = tx.send(wrap(event));
        }
    });
}

pub fn initial_model() -> Model {
    Model {
        link: None,
        state: HubState::NotConfigured,
        devices: vec![],
        prefs: Prefs::default(),
        paused: false,
        controlling: None,
        round_trips: vec![],
        arrivals: None,
        enrolling: false,
        enroll_error: None,
        recording: None,
        shortcut_error: None,
        hotkey_error: None,
        control_error: None,
        autostart: false,
        update: None,
        update_status: String::new(),
        default_name: std::env::var("COMPUTERNAME")
            .ok()
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "PC".into()),
    }
}

impl Bridge {
    fn publish(&self) {
        *self.shared.model.lock().unwrap() = self.m.clone();
        if let Some(repaint) = self.shared.repaint.lock().unwrap().as_ref() {
            repaint();
        }
    }

    fn save_prefs(&mut self) {
        self.m.prefs.save();
        *self.gate.lock().unwrap() = Gate {
            features: self.m.prefs.features,
            paused: self.m.paused,
        };
    }

    fn handle(&mut self, msg: Msg) {
        while self.transfers.try_join_next().is_some() {}
        match msg {
            Msg::Hub(HubEvent::State(state)) => {
                // Online dots go stale the moment the socket drops; the next HELLO brings a fresh list.
                if !matches!(state, HubState::Connected { .. }) {
                    self.m.devices.clear();
                    self.end_control(false);
                }
                self.m.state = state;
            }
            Msg::Hub(HubEvent::Frame(frame)) => self.frame(frame),
            Msg::Hub(HubEvent::Binary(data)) => self.returned(&data),
            Msg::Input(event) => self.input_event(event),
            Msg::Clip(ClipEvent::Copied(copied)) => self.copied(copied),
            Msg::Clip(ClipEvent::Failed(message)) => self.notify("Clipboard", &message),
            Msg::Ui(action) => self.action(action),
            Msg::Enrolled(result) => {
                self.m.enrolling = false;
                match result {
                    Ok(link) => {
                        if !prefs::save_link(Some(&link)) {
                            self.m.enroll_error = Some("Windows could not securely save the hub token.".into());
                            return;
                        }
                        self.m.prefs.last_address = link.address.display();
                        self.save_prefs();
                        self.configure(Some(link));
                    }
                    Err(e) => self.m.enroll_error = Some(e),
                }
            }
            Msg::Notify(title, body) => self.notify(&title, &body),
            Msg::UpdateChecked {
                update,
                error,
                manual,
            } => {
                let now = chrono::Local::now().format("%H:%M");
                self.m.update_status = match (&update, error) {
                    (_, Some(e)) => format!("Check failed: {e}"),
                    (Some(u), None) => format!("Version {} available (checked {now})", u.version),
                    (None, None) => format!("Up to date (checked {now})"),
                };
                if let Some(u) = &update
                    && (manual || self.notified_update.as_ref() != Some(&u.version))
                {
                    self.notified_update = Some(u.version.clone());
                    self.notify(
                        &format!("LiteBridge {} update", u.version),
                        u.summary
                            .as_deref()
                            .unwrap_or("Open the release page from Settings."),
                    );
                }
                self.m.update = update;
            }
            Msg::UdpOpened { route, moves } => {
                if route == self.route && self.m.controlling.is_some() {
                    self.udp = moves;
                    self.batcher.reset_totals();
                }
            }
            Msg::FlushMoves => {
                self.flush_scheduled = false;
                self.flush_moves();
            }
            Msg::Probe(route) => {
                if route == self.route && self.m.controlling.is_some() {
                    self.send_probe();
                }
            }
        }
    }

    fn frame(&mut self, frame: Inbound) {
        match frame {
            Inbound::Hello { devices, .. } => self.m.devices = devices,
            Inbound::DeviceJoined(device) => self.notify(
                "New device connected",
                &format!(
                    "{} joined the hub. Remove it in Settings if you don’t recognize it.",
                    device.label
                ),
            ),
            Inbound::ClipText(clip) => {
                if self.m.paused || !self.m.prefs.features.text {
                    return;
                }
                self.echo.note_received(&clip.sha256, Instant::now());
                let _ = self.clipboard.send(ClipCommand::Text(clip.text.clone()));
                self.notify(
                    &format!("Text copied from {}", self.label_of(clip.from.as_deref())),
                    "Clipboard updated",
                );
            }
            Inbound::Otp(otp) => {
                if self.m.paused || !self.m.prefs.features.otp {
                    return;
                }
                self.echo
                    .note_received(&frames::sha256_hex(otp.code.as_bytes()), Instant::now());
                let _ = self.clipboard.send(ClipCommand::Otp(otp.code.clone()));
                self.notify(
                    "Verification code copied",
                    &format!(
                        "Clears in {} seconds if unchanged.",
                        clipboard::OTP_LIFETIME.as_secs()
                    ),
                );
            }
            Inbound::FileOffer(offer) => {
                if self.m.paused || !self.m.prefs.features.files {
                    return;
                }
                let (Some(client), Some(link)) = (self.http.clone(), self.m.link.clone()) else {
                    return;
                };
                let sender = self.label_of(offer.from.as_deref());
                let (tx, clipboard) = (self.tx.clone(), self.clipboard.clone());
                self.echo.note_received(&offer.sha256, Instant::now());
                self.transfers.spawn(async move {
                    let image = offer.mime_type.starts_with("image/");
                    let folder = if image {
                        clipboard::new_slot().ok()
                    } else {
                        downloads_folder()
                    };
                    let Some(folder) = folder else { return };
                    let (title, body) = match http::download(&client, &link, &offer, &folder).await
                    {
                        Ok(path) if image => {
                            let _ = clipboard.send(ClipCommand::Image(path));
                            (format!("Image copied from {sender}"), offer.safe_filename())
                        }
                        Ok(path) => (
                            format!("File received from {sender}"),
                            format!(
                                "{} · Downloads\\LiteBridge",
                                path.file_name().unwrap_or_default().to_string_lossy()
                            ),
                        ),
                        Err(e) => (
                            "Couldn’t receive file".into(),
                            format!("{}: {e}", offer.safe_filename()),
                        ),
                    };
                    let _ = tx.send(Msg::Notify(title, body));
                });
            }
            Inbound::ControlMode {
                active: true,
                target,
                udp: Some(offer),
                ..
            } => {
                if self.m.controlling.as_ref().map(|d| &d.id) != Some(&target)
                    || !self.m.prefs.udp_input
                {
                    return;
                }
                let Some(host) = self.m.link.as_ref().map(|l| l.address.host.clone()) else {
                    return;
                };
                let (tx, route) = (self.tx.clone(), self.route);
                tokio::spawn(async move {
                    let moves = UdpMoves::open(&host, offer.port, &offer.token).await;
                    let _ = tx.send(Msg::UdpOpened { route, moves });
                });
            }
            Inbound::ControlMode {
                active,
                target,
                reason,
                ..
            } => {
                // Switching phones ends the old route with "switched", which may arrive after switching back.
                if !active
                    && self.m.controlling.as_ref().map(|d| &d.id) == Some(&target)
                    && reason.as_deref() != Some("switched")
                {
                    log::info!("hub ended control ({reason:?})");
                    self.end_control(false);
                }
            }
        }
    }

    fn copied(&mut self, copied: Copied) {
        if self.m.paused {
            return;
        }
        match copied {
            Copied::Text { text, sha256 } => {
                if !self.m.prefs.features.text || self.echo.is_echo(&sha256, Instant::now()) {
                    return;
                }
                self.hub.text(Outbound::clip_text(text).0.to_json());
            }
            Copied::File(file) => {
                if !self.m.prefs.features.files || self.echo.is_echo(&file.sha256, Instant::now()) {
                    return;
                }
                self.send_file(file);
            }
        }
    }

    fn send_file(&mut self, file: PreparedFile) {
        let (Some(client), Some(link)) = (self.http.clone(), self.m.link.clone()) else {
            return;
        };
        let (hub, tx) = (self.hub.clone(), self.tx.clone());
        self.transfers.spawn(async move {
            let id = frames::new_id();
            match http::upload(&client, &link, &id, &file).await {
                Ok(()) => hub.text(
                    Outbound::FileOffer(FileOfferOut {
                        id,
                        sha256: file.sha256,
                        filename: file.filename,
                        mime_type: file.mime_type,
                        size: file.size,
                        ts: frames::now_ms(),
                    })
                    .to_json(),
                ),
                Err(e) => {
                    let _ = tx.send(Msg::Notify("Couldn’t send file".into(), e));
                }
            }
        });
    }

    fn action(&mut self, action: Action) {
        match action {
            Action::Enroll { address, name } => {
                let Some(address) = crate::core::address::HubAddress::parse(&address) else {
                    self.m.enroll_error = Some("Invalid hub address. Try 100.101.102.103 or hub.tailnet.ts.net.".into());
                    return;
                };
                let label = if name.trim().is_empty() {
                    self.m.default_name.clone()
                } else {
                    name.trim().to_string()
                };
                self.m.enrolling = true;
                self.m.enroll_error = None;
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let result = http::enroll(&address, &label)
                        .await
                        .map_err(|e| e.to_string());
                    let _ = tx.send(Msg::Enrolled(result));
                });
            }
            Action::Forget => {
                let Some(id) = self.m.link.as_ref().map(|l| l.device_id.clone()) else {
                    return;
                };
                if !prefs::save_link(None) {
                    self.notify("Could not disconnect", "Windows could not remove the saved token.");
                    return;
                }
                let hub = self.hub.clone();
                tokio::spawn(async move {
                    hub.text_flushed(Outbound::Remove { id }.to_json()).await;
                    hub.send(HubCommand::Configure(None));
                });
                self.m.link = None;
                self.http = None;
            }
            Action::Rename(label) => {
                let label = label.trim().to_string();
                if !label.is_empty() && Some(&label) != self.m.this_device().map(|d| &d.label) {
                    self.hub.text(Outbound::Rename { label }.to_json());
                }
            }
            Action::Remove(id) => self.hub.text(Outbound::Remove { id }.to_json()),
            Action::Reconnect => self.hub.send(HubCommand::Reconnect),
            Action::SetFeatures(features) => {
                self.m.prefs.features = features;
                self.save_prefs();
            }
            Action::TogglePaused => {
                self.m.paused = !self.m.paused;
                if self.m.paused {
                    self.gate.lock().unwrap().paused = true;
                    self.transfers.abort_all();
                }
                self.save_prefs();
            }
            Action::ToggleControl => {
                if self.m.controlling.is_some() {
                    self.end_control(true);
                } else {
                    self.start_control();
                }
            }
            Action::Control(id) => {
                self.set_preferred(Some(id));
                if self.m.controlling.is_none() {
                    self.start_control();
                }
            }
            Action::SetPreferredTarget(id) => self.set_preferred(id),
            Action::SetUdp(on) => {
                self.m.prefs.udp_input = on;
                self.save_prefs();
            }
            Action::Record(target) => {
                self.m.recording = Some(target);
                self.m.shortcut_error = None;
                self.input.send(InputCommand::Record {
                    any_key: target == RecordTarget::Language,
                });
            }
            Action::CancelRecord => {
                self.m.recording = None;
                self.input.send(InputCommand::CancelRecord);
            }
            Action::Unbind(action) => {
                self.m.prefs.phone_shortcuts.remove(&action);
                self.save_prefs();
            }
            Action::SetAutostart(on) => {
                if let Err(e) = platform::set_autostart(on) {
                    self.notify("Couldn’t change startup settings", &e);
                }
                self.m.autostart = platform::autostart_enabled();
            }
            Action::SetAutoUpdate(on) => {
                self.m.prefs.auto_update = on;
                self.save_prefs();
            }
            Action::CheckUpdate => {
                self.m.update_status = "Checking…".into();
                check_update(self.tx.clone(), true);
            }
            Action::OpenUpdatePage => {
                if let Some(update) = &self.m.update {
                    platform::open(&update.page);
                }
            }
            Action::OpenDownloads => {
                if let Some(folder) = downloads_folder() {
                    let _ = std::fs::create_dir_all(&folder);
                    platform::open(&folder.to_string_lossy());
                }
            }
            Action::Quit => {
                let hub = self.hub.clone();
                let target = self.m.controlling.as_ref().map(|d| d.id.clone());
                self.input.send(InputCommand::EndCapture);
                tokio::spawn(async move {
                    if let Some(target) = target {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(1),
                            hub.text_flushed(
                                Outbound::Control {
                                    active: false,
                                    target,
                                }
                                .to_json(),
                            ),
                        )
                        .await;
                    }
                    std::process::exit(0);
                });
            }
        }
    }

    fn configure(&mut self, link: Option<HubLink>) {
        self.http = link
            .as_ref()
            .map(|l| http::hub_client(&Pin::new(Some(l.fingerprint.clone()))));
        self.m.link = link.clone();
        self.hub.send(HubCommand::Configure(link));
    }

    fn set_preferred(&mut self, id: Option<String>) {
        self.m.prefs.control_target = id;
        self.save_prefs();
        if self.m.controlling.is_some()
            && let Some(target) = self.m.control_target()
        {
            self.switch_control(target);
        }
    }

    fn input_event(&mut self, event: InputEvent) {
        match event {
            InputEvent::Hotkey => self.action(Action::ToggleControl),
            InputEvent::HotkeyRegistered(result) => self.m.hotkey_error = result.err(),
            InputEvent::CaptureStarted(true) => {}
            InputEvent::CaptureStarted(false) => {
                self.m.control_error = Some("Couldn’t capture keyboard and mouse".into());
                self.end_control(true);
            }
            InputEvent::Recorded(key) => {
                let Some(target) = self.m.recording.take() else {
                    return;
                };
                let Some((code, mods)) = key else { return };
                self.bind(target, Shortcut { vk: code, mods });
            }
            InputEvent::Emit(emit) => self.emit(emit),
        }
    }

    fn bind(&mut self, target: RecordTarget, shortcut: Shortcut) {
        match target {
            RecordTarget::Language => {
                self.m.prefs.language_key = shortcut.vk;
            }
            RecordTarget::Toggle => {
                if !shortcut.is_usable() {
                    self.m.shortcut_error =
                        Some("Use Ctrl, Alt or Win with another key, or use a function key".into());
                    return;
                }
                self.m.prefs.phone_shortcuts.retain(|_, s| *s != shortcut);
                self.m.prefs.toggle_shortcut = shortcut;
                self.input.send(InputCommand::SetHotkey(shortcut));
            }
            RecordTarget::Phone(action) => {
                if !shortcut.is_usable() {
                    self.m.shortcut_error =
                        Some("Use Ctrl, Alt or Win with another key, or use a function key".into());
                    return;
                }
                if shortcut == self.m.prefs.toggle_shortcut {
                    self.m.shortcut_error =
                        Some("That shortcut switches control. Choose another.".into());
                    return;
                }
                self.m.prefs.phone_shortcuts.retain(|_, s| *s != shortcut);
                self.m.prefs.phone_shortcuts.insert(action, shortcut);
            }
        }
        self.save_prefs();
    }

    fn capture_config(&self) -> CaptureConfig {
        CaptureConfig {
            toggle: self.m.prefs.toggle_shortcut,
            language_key: self.m.prefs.language_key,
            phone_shortcuts: self.m.prefs.phone_shortcuts.clone(),
        }
    }

    fn start_control(&mut self) {
        if self.m.controlling.is_some() {
            return;
        }
        let Some(target) = self.m.control_target() else {
            self.m.control_error = Some("No phone available".into());
            return;
        };
        self.m.control_error = None;
        self.input
            .send(InputCommand::BeginCapture(self.capture_config()));
        self.begin_route(target);
    }

    fn begin_route(&mut self, target: DeviceInfo) {
        self.route = self.route.wrapping_add(1);
        self.udp = None;
        self.batcher = MoveBatcher::default();
        self.m.round_trips.clear();
        self.m.arrivals = None;
        self.hub.text(
            Outbound::Control {
                active: true,
                target: target.id.clone(),
            }
            .to_json(),
        );
        self.m.controlling = Some(target);
        self.send_probe();
    }

    /// Keeps the PC's input captured and points it at another phone. The hub ends the old route
    /// ("switched") and the old phone lets go of every key and button.
    fn switch_control(&mut self, target: DeviceInfo) {
        if self.m.controlling.as_ref().map(|d| &d.id) == Some(&target.id) {
            return;
        }
        self.begin_route(target);
    }

    /// `tell_hub` is false when the hub already ended it or the connection is gone.
    fn end_control(&mut self, tell_hub: bool) {
        let Some(target) = self.m.controlling.take() else {
            return;
        };
        self.input.send(InputCommand::EndCapture);
        self.udp = None;
        self.route = self.route.wrapping_add(1);
        if tell_hub {
            self.hub.text(
                Outbound::Control {
                    active: false,
                    target: target.id,
                }
                .to_json(),
            );
        }
    }

    fn emit(&mut self, emit: Emit) {
        if self.m.controlling.is_none() {
            return;
        }
        match emit {
            Emit::Move { dx, dy } => {
                self.batcher.add(dx, dy);
                if self.last_move_sent.elapsed() >= MOVE_INTERVAL {
                    self.flush_moves();
                } else if !self.flush_scheduled {
                    self.flush_scheduled = true;
                    let (tx, wait) = (
                        self.tx.clone(),
                        MOVE_INTERVAL.saturating_sub(self.last_move_sent.elapsed()),
                    );
                    tokio::spawn(async move {
                        tokio::time::sleep(wait).await;
                        let _ = tx.send(Msg::FlushMoves);
                    });
                }
            }
            Emit::Packet(packet) => {
                // Anything else goes out after the movement before it, so a click lands where the pointer is.
                self.flush_moves();
                if let Some(total) = self.batcher.sync_total() {
                    self.hub.binary(total);
                }
                self.hub.binary(packet);
            }
            Emit::Action(action) => self.perform(action),
            Emit::End => self.end_control(true),
        }
    }

    fn flush_moves(&mut self) {
        let udp = self.udp.as_ref().map(UdpMoves::ready);
        match self.batcher.flush(udp) {
            Some(MoveOut::WebSocket(packet)) => self.hub.binary(packet),
            Some(MoveOut::Udp(packet)) => {
                if let Some(udp) = &self.udp {
                    udp.send(&packet);
                }
            }
            None => return,
        }
        self.last_move_sent = Instant::now();
    }

    fn perform(&mut self, action: PhoneAction) {
        if let Some(code) = action.android_key_code() {
            self.hub.binary(packets::phone_key(code));
            return;
        }
        if action == PhoneAction::NextPhone {
            let Some(current) = self.m.controlling.as_ref().map(|d| d.id.clone()) else {
                return;
            };
            if let Some(next) =
                frames::next_control_target(&current, &self.m.other_devices()).cloned()
            {
                self.m.prefs.control_target = Some(next.id.clone());
                self.save_prefs();
                self.switch_control(next);
            }
        }
    }

    /// Measures input latency: the phone echoes the probe, which carries the send time.
    fn send_probe(&mut self) {
        let nanos = self.probe_clock.elapsed().as_nanos() as u64;
        self.hub.binary(packets::probe(nanos, self.route));
    }

    fn returned(&mut self, data: &[u8]) {
        match packets::parse_returned(data) {
            Some(Returned::Arrivals {
                moves,
                over30,
                over100,
                longest,
                ..
            }) => self.m.arrivals = Some((moves, over30, over100, longest)),
            Some(Returned::Probe {
                sent_nanos,
                session,
            }) if session == self.route && self.m.controlling.is_some() => {
                let now = self.probe_clock.elapsed().as_nanos() as u64;
                self.m
                    .round_trips
                    .push(now.saturating_sub(sent_nanos) as f64 / 1e6);
                let (tx, route) = (self.tx.clone(), self.route);
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    let _ = tx.send(Msg::Probe(route));
                });
            }
            _ => {}
        }
    }

    fn label_of(&self, id: Option<&str>) -> String {
        self.m
            .devices
            .iter()
            .find(|d| Some(d.id.as_str()) == id)
            .map(|d| d.label.clone())
            .or(id.map(str::to_string))
            .unwrap_or_else(|| "Another device".into())
    }

    fn notify(&self, title: &str, body: &str) {
        log::info!("notify: {title}: {body}");
        if !self.m.prefs.features.notifications {
            return;
        }
        let (title, body) = (title.to_string(), body.to_string());
        tokio::task::spawn_blocking(move || {
            let mut notification = notify_rust::Notification::new();
            notification.summary(&title).body(&body);
            if let Err(e) = notification.show() {
                log::warn!("notification failed: {e}");
            }
        });
    }

    /// Start at login is on by default; after the first launch the user's choice stands.
    fn enable_autostart_once(&mut self) {
        if self.m.prefs.autostart_configured || cfg!(debug_assertions) {
            return;
        }
        self.m.prefs.autostart_configured = true;
        self.save_prefs();
        if !self.m.autostart && platform::set_autostart(true).is_ok() {
            self.m.autostart = true;
        }
    }

    fn schedule_update_checks(&self) {
        let (tx, shared) = (self.tx.clone(), self.shared.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(10)).await;
            loop {
                if shared.model.lock().unwrap().prefs.auto_update {
                    check_update(tx.clone(), false);
                }
                tokio::time::sleep(Duration::from_secs(12 * 3600)).await;
            }
        });
    }
}

fn check_update(tx: UnboundedSender<Msg>, manual: bool) {
    tokio::spawn(async move {
        let msg = match http::latest_release().await {
            Ok(json) => Msg::UpdateChecked {
                update: update_from_latest(&json, &AppVersion::current()),
                error: None,
                manual,
            },
            Err(e) => Msg::UpdateChecked {
                update: None,
                error: Some(e),
                manual,
            },
        };
        let _ = tx.send(msg);
    });
}

/// Files other devices send, other than images, are kept in Downloads\LiteBridge.
fn downloads_folder() -> Option<std::path::PathBuf> {
    dirs::download_dir().map(|d| d.join("LiteBridge"))
}
