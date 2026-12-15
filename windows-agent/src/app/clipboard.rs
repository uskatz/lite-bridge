//! Watches the PC clipboard for text and images and writes what other devices send. arboard and
//! the clipboard want one owner, so a single thread does both, polling every 250 ms.

use super::prefs::{Features, data_dir};
use crate::core::frames::sha256_hex;
use crate::net::http::{PreparedFile, mime_for};
use crate::platform;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::mpsc::UnboundedSender;

pub const OTP_LIFETIME: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub enum Copied {
    Text { text: String, sha256: String },
    File(PreparedFile),
}

#[derive(Debug)]
pub enum ClipEvent {
    Copied(Copied),
    Failed(String),
}

pub enum ClipCommand {
    Text(String),
    /// Kept out of Windows clipboard history and cloud sync, and cleared after a minute.
    Otp(String),
    Image(PathBuf),
}

/// What the watcher may read right now; the bridge keeps it current.
#[derive(Clone, Copy, Default)]
pub struct Gate {
    pub features: Features,
    pub paused: bool,
}

pub fn spawn(events: UnboundedSender<ClipEvent>, gate: Arc<Mutex<Gate>>) -> Sender<ClipCommand> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("clipboard".into())
        .spawn(move || run(rx, events, gate))
        .expect("clipboard thread");
    tx
}

pub fn cache_dir() -> PathBuf {
    data_dir().join("cache")
}

/// A fresh folder under the cache, so a received name never collides.
pub fn new_slot() -> std::io::Result<PathBuf> {
    let slot = cache_dir().join(crate::core::frames::new_id());
    std::fs::create_dir_all(&slot)?;
    Ok(slot)
}

/// Drops cache slots older than a day.
pub fn prune_cache() {
    let Ok(entries) = std::fs::read_dir(cache_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).map(|t| {
            SystemTime::now().duration_since(t).unwrap_or_default() > Duration::from_secs(24 * 3600)
        });
        if old.unwrap_or(true) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

struct Watcher {
    clipboard: arboard::Clipboard,
    events: UnboundedSender<ClipEvent>,
    gate: Arc<Mutex<Gate>>,
    last_sequence: Option<u32>,
    /// Off Windows there is no sequence number; the text itself tells a change.
    last_text_hash: Option<String>,
    otp_clear: Option<(Instant, Option<u32>)>,
}

fn run(
    commands: Receiver<ClipCommand>,
    events: UnboundedSender<ClipEvent>,
    gate: Arc<Mutex<Gate>>,
) {
    let clipboard = match arboard::Clipboard::new() {
        Ok(c) => c,
        Err(e) => {
            let _ = events.send(ClipEvent::Failed(format!(
                "Can’t open clipboard: {e}"
            )));
            return;
        }
    };
    let mut watcher = Watcher {
        clipboard,
        events,
        gate,
        last_sequence: platform::clipboard_sequence(),
        last_text_hash: None,
        otp_clear: None,
    };
    watcher.last_text_hash = watcher
        .clipboard
        .get_text()
        .ok()
        .map(|t| sha256_hex(t.as_bytes()));
    loop {
        match commands.recv_timeout(Duration::from_millis(250)) {
            Ok(command) => watcher.apply(command),
            Err(RecvTimeoutError::Timeout) => watcher.poll(),
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

impl Watcher {
    fn poll(&mut self) {
        if let Some((deadline, sequence)) = self.otp_clear
            && Instant::now() >= deadline
        {
            self.otp_clear = None;
            if platform::clipboard_sequence() == sequence {
                let _ = self.clipboard.clear();
                self.mark_own_write();
            }
        }
        let gate = *self.gate.lock().unwrap();
        match platform::clipboard_sequence() {
            Some(sequence) => {
                if Some(sequence) == self.last_sequence {
                    return;
                }
                self.last_sequence = Some(sequence);
                // Apps that write several formats do it in steps, so read once the clipboard has settled.
                std::thread::sleep(Duration::from_millis(150));
                if platform::clipboard_sequence() != Some(sequence)
                    || gate.paused
                    || platform::clipboard_is_private()
                {
                    return;
                }
                self.capture(gate.features);
            }
            None => {
                let Ok(text) = self.clipboard.get_text() else {
                    return;
                };
                let hash = sha256_hex(text.as_bytes());
                if self.last_text_hash.as_deref() == Some(hash.as_str()) {
                    return;
                }
                self.last_text_hash = Some(hash.clone());
                if !gate.paused
                    && gate.features.text
                    && !text.is_empty()
                    && text.len() <= crate::core::frames::MAX_TEXT_BYTES
                {
                    self.send(Copied::Text { text, sha256: hash });
                }
            }
        }
    }

    /// Copied files first (only a single image goes, as an image), then text, then image data:
    /// Office copies text with a picture of it, and the text is what was meant.
    fn capture(&mut self, features: Features) {
        if let Ok(files) = self.clipboard.get().file_list() {
            if let [file] = files.as_slice() {
                if features.files && mime_for(file).starts_with("image/") {
                    self.prepare_file(file);
                }
            }
            return;
        }
        if let Ok(text) = self.clipboard.get_text() {
            if features.text
                && !text.is_empty()
                && text.len() <= crate::core::frames::MAX_TEXT_BYTES
            {
                let sha256 = sha256_hex(text.as_bytes());
                self.send(Copied::Text { text, sha256 });
            }
            return;
        }
        if features.files {
            if let Ok(image) = self.clipboard.get_image() {
                match encode_png(&image) {
                    Ok(path) => self.prepare_file(&path),
                    Err(e) => self.fail(format!("Can’t send image: {e}")),
                }
            }
        }
    }

    fn prepare_file(&mut self, path: &Path) {
        match PreparedFile::describe(path) {
            Ok(file) => self.send(Copied::File(file)),
            Err(e) => self.fail(format!("Can’t send file: {e}")),
        }
    }

    fn apply(&mut self, command: ClipCommand) {
        if self.gate.lock().unwrap().paused { return; }
        let result = match command {
            ClipCommand::Text(text) => {
                self.last_text_hash = Some(sha256_hex(text.as_bytes()));
                self.clipboard.set_text(text)
            }
            ClipCommand::Otp(code) => {
                self.last_text_hash = Some(sha256_hex(code.as_bytes()));
                let result = set_secret_text(&mut self.clipboard, code);
                self.mark_own_write();
                self.otp_clear = Some((
                    Instant::now() + OTP_LIFETIME,
                    platform::clipboard_sequence(),
                ));
                result
            }
            ClipCommand::Image(path) => match decode_image(&path) {
                Ok(image) => self.clipboard.set_image(image),
                Err(e) => {
                    self.fail(format!("Can’t copy image: {e}"));
                    return;
                }
            },
        };
        self.mark_own_write();
        if let Err(e) = result {
            self.fail(format!("Can’t write to clipboard: {e}"));
        }
    }

    /// What this app just wrote is not a copy to send back.
    fn mark_own_write(&mut self) {
        self.last_sequence = platform::clipboard_sequence();
    }

    fn send(&self, copied: Copied) {
        let _ = self.events.send(ClipEvent::Copied(copied));
    }

    fn fail(&self, message: String) {
        let _ = self.events.send(ClipEvent::Failed(message));
    }
}

#[cfg(windows)]
fn set_secret_text(clipboard: &mut arboard::Clipboard, text: String) -> Result<(), arboard::Error> {
    use arboard::SetExtWindows;
    clipboard
        .set()
        .exclude_from_history()
        .exclude_from_cloud()
        .text(text)
}

#[cfg(not(windows))]
fn set_secret_text(clipboard: &mut arboard::Clipboard, text: String) -> Result<(), arboard::Error> {
    clipboard.set_text(text)
}

fn encode_png(image: &arboard::ImageData) -> Result<PathBuf, String> {
    let buffer = image::RgbaImage::from_raw(
        image.width as u32,
        image.height as u32,
        image.bytes.to_vec(),
    )
    .ok_or("Invalid image size")?;
    let name = format!(
        "Image-{}.png",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    );
    let path = new_slot().map_err(|e| e.to_string())?.join(name);
    buffer
        .save_with_format(&path, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(path)
}

fn decode_image(path: &Path) -> Result<arboard::ImageData<'static>, String> {
    let rgba = image::open(path).map_err(|e| e.to_string())?.to_rgba8();
    Ok(arboard::ImageData {
        width: rgba.width() as usize,
        height: rgba.height() as usize,
        bytes: rgba.into_raw().into(),
    })
}
