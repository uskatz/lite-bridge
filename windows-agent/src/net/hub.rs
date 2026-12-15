//! One WebSocket to the hub, reconnecting with backoff (1, 2, 4, 8, 15 s). Stops for good when
//! retrying cannot help: the device was removed, the hub speaks another protocol, or the hub's
//! certificate is not the one pinned at enrollment.

use super::HubLink;
use super::tls::Pin;
use crate::core::frames::{Inbound, PROTOCOL_VERSION, Peer};
use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{Instant, sleep, timeout};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HubState {
    NotConfigured,
    Connecting,
    Connected { peers: Vec<Peer> },
    Waiting { reason: String },
    Stopped(Stop),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Removed,
    Outdated(i64),
    WrongCertificate,
}

impl Stop {
    pub fn message(&self) -> String {
        match self {
            Stop::Removed => "This device was removed from the hub".into(),
            Stop::Outdated(hub) => {
                format!("Hub protocol {hub} is incompatible. Update required.")
            }
            Stop::WrongCertificate => "Hub certificate has changed since registration".into(),
        }
    }
}

#[derive(Debug)]
pub enum HubEvent {
    State(HubState),
    Frame(Inbound),
    /// Binary input packets coming back from a device this PC controls (probe echoes).
    Binary(Vec<u8>),
}

pub enum HubCommand {
    Configure(Option<HubLink>),
    Reconnect,
    /// `sent` fires once the frame is written, or right away when there is no connection.
    Text(String, Option<oneshot::Sender<()>>),
    Binary(Vec<u8>),
}

const PING_EVERY: Duration = Duration::from_secs(60);
/// A ping unanswered this long means the socket died without telling us (sleep, a network switch).
const PONG_WITHIN: Duration = Duration::from_secs(20);
const MAX_MESSAGE: usize = 1024 * 1024;

#[derive(Clone)]
pub struct HubHandle(mpsc::UnboundedSender<HubCommand>);

impl HubHandle {
    pub fn send(&self, command: HubCommand) {
        let _ = self.0.send(command);
    }

    pub fn text(&self, text: String) {
        self.send(HubCommand::Text(text, None));
    }

    pub fn binary(&self, data: Vec<u8>) {
        self.send(HubCommand::Binary(data));
    }

    /// Resolves once the frame is written (or dropped for lack of a connection).
    pub async fn text_flushed(&self, text: String) {
        let (tx, rx) = oneshot::channel();
        self.send(HubCommand::Text(text, Some(tx)));
        let _ = rx.await;
    }
}

pub fn spawn(events: mpsc::UnboundedSender<HubEvent>) -> HubHandle {
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(run(rx, events));
    HubHandle(tx)
}

enum Ended {
    Retry(String),
    Stop(Stop),
    Reconfigure(Option<HubLink>),
    Reconnect,
    Shutdown,
}

async fn run(
    mut commands: mpsc::UnboundedReceiver<HubCommand>,
    events: mpsc::UnboundedSender<HubEvent>,
) {
    let state = |s: HubState| {
        let _ = events.send(HubEvent::State(s));
    };
    let mut link: Option<HubLink> = None;
    let mut stopped = false;
    let mut backoff = Duration::from_secs(1);
    state(HubState::NotConfigured);
    loop {
        let ended = match (&link, stopped) {
            (Some(current), false) => {
                state(HubState::Connecting);
                session(current, &mut commands, &events, &mut backoff).await
            }
            _ => idle(&mut commands).await,
        };
        match ended {
            Ended::Shutdown => return,
            Ended::Reconfigure(next) => {
                link = next;
                stopped = false;
                backoff = Duration::from_secs(1);
                if link.is_none() {
                    state(HubState::NotConfigured);
                }
            }
            Ended::Reconnect => backoff = Duration::from_secs(1),
            Ended::Stop(reason) => {
                stopped = true;
                state(HubState::Stopped(reason));
            }
            Ended::Retry(reason) => {
                state(HubState::Waiting { reason });
                let wake = Instant::now() + backoff;
                backoff = (backoff * 2).min(Duration::from_secs(15));
                match wait_until(wake, &mut commands).await {
                    Some(Ended::Reconfigure(next)) => {
                        link = next;
                        backoff = Duration::from_secs(1);
                        if link.is_none() {
                            state(HubState::NotConfigured);
                        }
                    }
                    Some(Ended::Shutdown) => return,
                    Some(Ended::Reconnect) => backoff = Duration::from_secs(1),
                    _ => {}
                }
            }
        }
    }
}

/// Not connected: answer sends right away and wait for a new link or a retry request.
async fn idle(commands: &mut mpsc::UnboundedReceiver<HubCommand>) -> Ended {
    loop {
        match commands.recv().await {
            None => return Ended::Shutdown,
            Some(HubCommand::Configure(link)) => return Ended::Reconfigure(link),
            Some(HubCommand::Reconnect) => return Ended::Reconnect,
            Some(HubCommand::Text(_, sent)) => drop(sent.map(|s| s.send(()))),
            Some(HubCommand::Binary(_)) => {}
        }
    }
}

async fn wait_until(
    wake: Instant,
    commands: &mut mpsc::UnboundedReceiver<HubCommand>,
) -> Option<Ended> {
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(wake) => return None,
            command = commands.recv() => match command {
                None => return Some(Ended::Shutdown),
                Some(HubCommand::Configure(link)) => return Some(Ended::Reconfigure(link)),
                Some(HubCommand::Reconnect) => return Some(Ended::Reconnect),
                Some(HubCommand::Text(_, sent)) => drop(sent.map(|s| s.send(()))),
                Some(HubCommand::Binary(_)) => {}
            },
        }
    }
}

async fn session(
    link: &HubLink,
    commands: &mut mpsc::UnboundedReceiver<HubCommand>,
    events: &mpsc::UnboundedSender<HubEvent>,
    backoff: &mut Duration,
) -> Ended {
    let pin = Pin::new(Some(link.fingerprint.clone()));
    let mut ws = match timeout(Duration::from_secs(15), connect(link, &pin)).await {
        Err(_) => return Ended::Retry("Connection timed out".into()),
        Ok(Err(_)) if pin.rejected() => return Ended::Stop(Stop::WrongCertificate),
        Ok(Err(WsError::Http(response))) if response.status().as_u16() == 401 => {
            return Ended::Stop(Stop::Removed);
        }
        Ok(Err(e)) => return Ended::Retry(e.to_string()),
        Ok(Ok(ws)) => ws,
    };
    let mut next_ping = Instant::now() + PING_EVERY;
    let mut pong_due: Option<Instant> = None;
    loop {
        let deadline = pong_due.unwrap_or(next_ping);
        tokio::select! {
            _ = sleep_until_instant(deadline) => {
                if pong_due.is_some() {
                    return Ended::Retry("Hub isn’t responding".into());
                }
                if let Err(e) = ws.send(Message::Ping(Vec::new().into())).await {
                    return Ended::Retry(e.to_string());
                }
                pong_due = Some(Instant::now() + PONG_WITHIN);
                next_ping = Instant::now() + PING_EVERY;
            }
            incoming = ws.next() => match incoming {
                None => return Ended::Retry("Connection lost".into()),
                Some(Err(e)) => return Ended::Retry(e.to_string()),
                Some(Ok(Message::Text(text))) => {
                    let Some(frame) = Inbound::parse(text.as_str()) else { continue };
                    if let Inbound::Hello { protocol, peers, .. } = &frame {
                        if *protocol != PROTOCOL_VERSION {
                            return Ended::Stop(Stop::Outdated(*protocol));
                        }
                        *backoff = Duration::from_secs(1);
                        let _ = events.send(HubEvent::State(HubState::Connected { peers: peers.clone() }));
                    }
                    let _ = events.send(HubEvent::Frame(frame));
                }
                Some(Ok(Message::Binary(data))) => {
                    let _ = events.send(HubEvent::Binary(data.to_vec()));
                }
                Some(Ok(Message::Pong(_))) => pong_due = None,
                Some(Ok(Message::Close(frame))) => {
                    if frame.as_ref().map(|f| f.code) == Some(CloseCode::Library(4401)) {
                        return Ended::Stop(Stop::Removed);
                    }
                    return Ended::Retry(frame.map(|f| format!("Hub closed the connection ({})", u16::from(f.code))).unwrap_or_else(|| "Hub closed the connection".into()));
                }
                Some(Ok(_)) => {}
            },
            command = commands.recv() => match command {
                None => return Ended::Shutdown,
                Some(HubCommand::Configure(next)) => {
                    let _ = ws.close(None).await;
                    return Ended::Reconfigure(next);
                }
                Some(HubCommand::Reconnect) => {
                    let _ = ws.close(None).await;
                    return Ended::Reconnect;
                }
                Some(HubCommand::Text(text, sent)) => {
                    let result = ws.send(Message::Text(text.into())).await;
                    if let Some(sent) = sent { let _ = sent.send(()); }
                    if let Err(e) = result { return Ended::Retry(e.to_string()); }
                }
                Some(HubCommand::Binary(data)) => {
                    if let Err(e) = ws.send(Message::Binary(data.into())).await { return Ended::Retry(e.to_string()); }
                }
            },
        }
    }
}

async fn sleep_until_instant(deadline: Instant) {
    sleep(deadline.saturating_duration_since(Instant::now())).await
}

type Socket = tokio_tungstenite::WebSocketStream<tokio_rustls::client::TlsStream<TcpStream>>;

async fn connect(link: &HubLink, pin: &Arc<Pin>) -> Result<Socket, WsError> {
    let address = &link.address;
    let tcp = TcpStream::connect((address.host.as_str(), address.port)).await?;
    let _ = tcp.set_nodelay(true);
    let name = rustls::pki_types::ServerName::try_from(address.host.clone())
        .map_err(|e| WsError::Io(std::io::Error::other(e)))?;
    let tls = TlsConnector::from(Arc::new(pin.client_config()))
        .connect(name, tcp)
        .await?;
    let mut request = address.web_socket().into_client_request()?;
    let bearer = format!("Bearer {}", link.token)
        .parse()
        .map_err(|_| WsError::Io(std::io::Error::other("bad token")))?;
    request.headers_mut().insert("Authorization", bearer);
    let config = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE));
    let (ws, _) = tokio_tungstenite::client_async_with_config(request, tls, Some(config)).await?;
    Ok(ws)
}
