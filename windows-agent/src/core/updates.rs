use serde::Deserialize;
use std::cmp::Ordering;

/// A dotted release version such as 0.3.1, compared number by number. A leading "v" is ignored.
#[derive(Clone, Debug, Eq)]
pub struct AppVersion(Vec<u64>);

impl AppVersion {
    pub fn parse(text: &str) -> Option<AppVersion> {
        let parts: Option<Vec<u64>> = text
            .strip_prefix('v')
            .unwrap_or(text)
            .split('.')
            .map(|p| p.parse().ok())
            .collect();
        parts.filter(|p| !p.is_empty()).map(AppVersion)
    }

    pub fn current() -> AppVersion {
        AppVersion::parse(env!("CARGO_PKG_VERSION")).expect("package version")
    }
}

impl Ord for AppVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        let n = self.0.len().max(other.0.len());
        (0..n)
            .map(|i| {
                self.0
                    .get(i)
                    .unwrap_or(&0)
                    .cmp(other.0.get(i).unwrap_or(&0))
            })
            .find(|o| o.is_ne())
            .unwrap_or(Ordering::Equal)
    }
}

impl PartialOrd for AppVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for AppVersion {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl std::fmt::Display for AppVersion {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let parts: Vec<String> = self.0.iter().map(u64::to_string).collect();
        f.write_str(&parts.join("."))
    }
}

/// A newer release than the running app. The Windows app does not install it itself: it has no
/// code signature to check the download against, so it opens the release page.
#[derive(Clone, Debug, PartialEq)]
pub struct AvailableUpdate {
    pub version: AppVersion,
    pub page: String,
    pub summary: Option<String>,
}

pub const LATEST_URL: &str = "https://api.github.com/repos/uskatz/lite-bridge/releases/latest";

/// Reads GitHub's latest-release JSON. None when it is not newer than `current` or carries no
/// Windows build (a file ending in `.exe`).
pub fn update_from_latest(json: &str, current: &AppVersion) -> Option<AvailableUpdate> {
    #[derive(Deserialize)]
    struct Asset {
        name: String,
    }
    #[derive(Deserialize)]
    struct Release {
        tag_name: String,
        html_url: String,
        body: Option<String>,
        assets: Vec<Asset>,
    }
    let release: Release = serde_json::from_str(json).ok()?;
    let version = AppVersion::parse(&release.tag_name)?;
    if version <= *current
        || !release.assets.iter().any(|a| a.name.ends_with(".exe"))
        || !release.html_url.starts_with("https://github.com/")
    {
        return None;
    }
    Some(AvailableUpdate {
        version,
        page: release.html_url,
        summary: release.body.as_deref().and_then(summary),
    })
}

/// The first line of the release notes as plain text: Markdown links keep their words, emphasis goes.
fn summary(notes: &str) -> Option<String> {
    let line = notes.lines().find(|l| !l.trim().is_empty())?;
    let mut out = String::new();
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|i| open + i) else {
            break;
        };
        let Some(end) = rest[close..].find(')').map(|i| close + i) else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Some(out.replace("**", ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        let v = |s| AppVersion::parse(s).unwrap();
        assert!(v("0.4.0") < v("v0.4.1"));
        assert!(v("0.10") > v("0.9.9"));
        assert_eq!(v("1.0"), v("1.0.0"));
        assert!(AppVersion::parse("1.x").is_none());
    }

    #[test]
    fn finds_windows_update() {
        let json = r#"{"tag_name":"v9.0.0","html_url":"https://github.com/uskatz/lite-bridge/releases/tag/v9.0.0",
            "body":"**Windows** support, see [docs](https://x).\nmore","assets":[{"name":"LiteBridge-9.0.0.dmg"},{"name":"LiteBridge-9.0.0-windows.exe"}]}"#;
        let update = update_from_latest(json, &AppVersion::parse("0.4.0").unwrap()).unwrap();
        assert_eq!(update.version.to_string(), "9.0.0");
        assert_eq!(
            update.summary.as_deref(),
            Some("Windows support, see docs.")
        );
        assert!(
            update_from_latest(
                &json.replace("windows.exe", "windows.zip"),
                &AppVersion::parse("0.4.0").unwrap()
            )
            .is_none()
        );
        assert!(update_from_latest(json, &AppVersion::parse("9.0.0").unwrap()).is_none());
    }
}
