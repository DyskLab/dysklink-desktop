//! A newer DyskLink for this PC, from the GitHub releases of DyskLab/dysklink-desktop, as 1.x looked for it: once a
//! day, off with `update.auto=false`. Nothing installs by itself: Download opens the installer that suits this system.

use serde::Deserialize;

pub const LATEST_URL: &str =
    "https://api.github.com/repos/DyskLab/dysklink-desktop/releases/latest";
pub const PAGE_URL: &str = "https://github.com/DyskLab/dysklink-desktop/releases";
pub const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub page: String,
    pub assets: Vec<(String, String)>,
}

/// "v0.1.3" as [0, 1, 3]. Anything after a dash, like "-beta", is ignored.
pub fn version(text: &str) -> Option<Vec<u32>> {
    let bare = text.trim().trim_start_matches(['v', 'V']);
    let bare = bare.split('-').next()?;
    bare.split('.').map(|p| p.parse().ok()).collect()
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    let (Some(a), Some(b)) = (version(candidate), version(current)) else {
        return false;
    };
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (
            a.get(i).copied().unwrap_or(0),
            b.get(i).copied().unwrap_or(0),
        );
        if x != y {
            return x > y;
        }
    }
    false
}

/// "desktop-v1.2.0", "v1.2.0", or "1.2.0" as "1.2.0"; None for a tag that isn't a version.
pub fn version_of(tag: &str) -> Option<String> {
    let bare = tag
        .trim()
        .trim_start_matches("desktop-")
        .trim_start_matches("Desktop-")
        .trim_start_matches(['v', 'V']);
    (bare.starts_with(|c: char| c.is_ascii_digit()) && version(bare).is_some())
        .then(|| bare.to_string())
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct Latest {
    tag_name: String,
    html_url: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

/// The release in GitHub's `releases/latest` answer, or None when it isn't one.
pub fn parse(body: &str) -> Option<Release> {
    let latest: Latest = serde_json::from_str(body).ok()?;
    if latest.draft {
        return None;
    }
    Some(Release {
        version: version_of(&latest.tag_name)?,
        page: latest.html_url.unwrap_or_else(|| PAGE_URL.to_string()),
        assets: latest
            .assets
            .into_iter()
            .map(|a| (a.name, a.browser_download_url))
            .collect(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Family {
    Debian,
    RedHat,
    Other,
}

/// From the text of /etc/os-release: its ID and ID_LIKE.
pub fn family(os_release: &str) -> Family {
    let values: Vec<String> = os_release
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            matches!(key.trim(), "ID" | "ID_LIKE")
                .then(|| value.trim().trim_matches(['"', '\'']).to_lowercase())
        })
        .flat_map(|v| v.split([' ', ',']).map(str::to_string).collect::<Vec<_>>())
        .collect();
    let any = |set: &[&str]| values.iter().any(|v| set.contains(&v.as_str()));
    if any(&[
        "debian",
        "ubuntu",
        "linuxmint",
        "pop",
        "elementary",
        "raspbian",
        "kali",
        "zorin",
        "neon",
    ]) {
        Family::Debian
    } else if any(&[
        "fedora",
        "rhel",
        "centos",
        "rocky",
        "almalinux",
        "suse",
        "opensuse",
        "opensuse-leap",
        "opensuse-tumbleweed",
        "sles",
        "mageia",
        "ol",
        "amzn",
    ]) {
        Family::RedHat
    } else {
        Family::Other
    }
}

/// The installer for this system, or None, and then the release page opens instead.
pub fn asset(release: &Release, windows: bool, family: Family) -> Option<&str> {
    let with = |ext: &str| {
        release
            .assets
            .iter()
            .find(|(name, _)| name.to_lowercase().ends_with(ext))
            .map(|(_, url)| url.as_str())
    };
    if windows {
        return with(".msi").or_else(|| with(".exe"));
    }
    match family {
        Family::Debian => with(".deb"),
        Family::RedHat => with(".rpm"),
        Family::Other => None,
    }
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Found(Release),
    Current,
    /// The repository has no release yet (404), or the latest isn't one.
    NoReleases,
    Failed(String),
}

/// One check, from the HTTP status and body of [LATEST_URL].
pub fn outcome(current: &str, answer: Result<(u16, String), String>) -> Outcome {
    let (status, body) = match answer {
        Ok(answer) => answer,
        Err(_) => return Outcome::Failed("Couldn't reach GitHub. Check the connection.".into()),
    };
    match status {
        404 => Outcome::NoReleases,
        403 | 429 => Outcome::Failed("GitHub is busy. Try again in an hour.".into()),
        200..=299 => match parse(&body) {
            Some(release) if is_newer(&release.version, current) => Outcome::Found(release),
            Some(_) => Outcome::Current,
            None => Outcome::NoReleases,
        },
        other => Outcome::Failed(format!("GitHub answered {other}.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BODY: &str = r#"{"tag_name":"v2.1.0","html_url":"https://github.com/DyskLab/dysklink-desktop/releases/tag/v2.1.0","draft":false,
        "assets":[{"name":"DyskLink-windows-x64.msi","browser_download_url":"https://x/msi"},
                  {"name":"DyskLink-linux-amd64.deb","browser_download_url":"https://x/deb"},
                  {"name":"DyskLink-linux-x86_64.rpm","browser_download_url":"https://x/rpm"}]}"#;

    #[test]
    fn compares_versions() {
        assert!(is_newer("2.0.0", "1.1.1"));
        assert!(is_newer("v2.0.1", "2.0.0"));
        assert!(!is_newer("2.0", "2.0.0"));
        assert!(!is_newer("2.0.0-beta", "2.0.0"));
        assert!(!is_newer("dev", "1.0.0"));
        assert_eq!(version_of("desktop-v1.2.0").as_deref(), Some("1.2.0"));
        assert_eq!(version_of("nightly"), None);
    }

    #[test]
    fn finds_the_installer_for_this_system() {
        let Outcome::Found(release) = outcome("2.0.0", Ok((200, BODY.into()))) else {
            panic!()
        };
        assert_eq!(asset(&release, true, Family::Other), Some("https://x/msi"));
        assert_eq!(
            asset(&release, false, Family::Debian),
            Some("https://x/deb")
        );
        assert_eq!(
            asset(&release, false, Family::RedHat),
            Some("https://x/rpm")
        );
        assert_eq!(asset(&release, false, Family::Other), None);
        assert_eq!(outcome("2.1.0", Ok((200, BODY.into()))), Outcome::Current);
        assert_eq!(
            outcome("2.0.0", Ok((404, String::new()))),
            Outcome::NoReleases
        );
        assert!(matches!(
            outcome("2.0.0", Ok((403, String::new()))),
            Outcome::Failed(_)
        ));
        assert!(matches!(
            outcome("2.0.0", Err("dns".into())),
            Outcome::Failed(_)
        ));
        assert_eq!(
            outcome("2.0.0", Ok((200, BODY.replace("false", "true")))),
            Outcome::NoReleases
        );
    }

    #[test]
    fn knows_linux_families() {
        assert_eq!(family("ID=ubuntu\nID_LIKE=debian\n"), Family::Debian);
        assert_eq!(
            family("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n"),
            Family::RedHat
        );
        assert_eq!(family("ID=arch\n"), Family::Other);
    }
}
