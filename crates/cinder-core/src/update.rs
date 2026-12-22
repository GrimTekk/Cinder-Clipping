//! Is there a newer Cinder on GitHub? The network request lives in the app;
//! this is the pure part: reading the GitHub answer and comparing versions.

use serde::Deserialize;

/// Where releases are published.
pub const REPO: &str = "GrimTekk/Cinder-Clipping";

pub fn latest_release_api() -> String {
    format!("https://api.github.com/repos/{REPO}/releases/latest")
}

pub fn releases_page() -> String {
    format!("https://github.com/{REPO}/releases")
}

/// A published release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// "2.1.0", without a leading "v".
    pub version: String,
    pub url: String,
    /// A few lines from the release notes, for the notice.
    pub highlights: Vec<String>,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    html_url: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
}

/// Read GitHub's `releases/latest` answer.
pub fn parse_latest(json: &str) -> Result<Release, String> {
    let r: GitHubRelease = serde_json::from_str(json).map_err(|e| format!("unexpected answer from GitHub ({e})"))?;
    if r.draft {
        return Err("the newest release is a draft".into());
    }
    let version = r.tag_name.trim().trim_start_matches(['v', 'V']).to_owned();
    if parse(&version).is_none() {
        return Err(format!("unrecognised release tag \"{}\"", r.tag_name));
    }
    Ok(Release { version, url: r.html_url.unwrap_or_else(releases_page), highlights: highlights(r.body.as_deref().unwrap_or(""), 3) })
}

/// Up to `limit` bullet points from markdown release notes, without the
/// markdown.
pub fn highlights(body: &str, limit: usize) -> Vec<String> {
    body.lines()
        .filter_map(|l| l.trim_start().strip_prefix("- ").or_else(|| l.trim_start().strip_prefix("* ")))
        .map(|l| l.replace(['*', '`', '_'], "").trim().trim_end_matches('.').to_owned())
        .filter(|l| !l.is_empty())
        .map(|l| if l.chars().count() > 110 { format!("{}…", l.chars().take(109).collect::<String>().trim_end()) } else { l })
        .take(limit)
        .collect()
}

/// (major, minor, patch, pre-release) where a release sorts after its own
/// pre-releases: 2.1.0-beta.2 < 2.1.0-rc.1 < 2.1.0.
fn parse(v: &str) -> Option<(Vec<u64>, Option<Vec<String>>)> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let v = v.split('+').next()?;
    let (nums, pre) = match v.split_once('-') {
        Some((n, p)) => (n, Some(p.split('.').map(str::to_owned).collect())),
        None => (v, None),
    };
    let nums: Vec<u64> = nums.split('.').map(|p| p.parse().ok()).collect::<Option<_>>()?;
    (!nums.is_empty()).then_some((nums, pre))
}

fn cmp_pre(a: &[String], b: &[String]) -> std::cmp::Ordering {
    for (x, y) in a.iter().zip(b) {
        let o = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            (Ok(_), Err(_)) => std::cmp::Ordering::Less,
            (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
            (Err(_), Err(_)) => x.cmp(y),
        };
        if o.is_ne() {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

/// True when `candidate` is strictly newer than `installed`. Anything that
/// doesn't parse is never newer, so odd tags stay quiet.
pub fn is_newer(candidate: &str, installed: &str) -> bool {
    use std::cmp::Ordering::*;
    let (Some((a, ap)), Some((b, bp))) = (parse(candidate), parse(installed)) else { return false };
    let len = a.len().max(b.len());
    let pad = |v: &[u64]| (0..len).map(|i| v.get(i).copied().unwrap_or(0)).collect::<Vec<_>>();
    match pad(&a).cmp(&pad(&b)) {
        Greater => true,
        Less => false,
        Equal => match (ap, bp) {
            (None, Some(_)) => true,
            (Some(a), Some(b)) => cmp_pre(&a, &b) == Greater,
            _ => false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert!(is_newer("2.0.1", "2.0.0"));
        assert!(is_newer("v2.1", "2.0.9"));
        assert!(is_newer("10.0.0", "9.9.9"));
        assert!(!is_newer("2.0.0", "2.0.0"));
        assert!(!is_newer("1.9.0", "2.0.0"));
        assert!(is_newer("2.1.0", "2.1.0-beta.1"), "a release beats its beta");
        assert!(!is_newer("2.1.0-beta.1", "2.1.0"));
        assert!(is_newer("2.1.0-beta.2", "2.1.0-beta.1"));
        assert!(is_newer("2.1.0-rc.1", "2.1.0-beta.9"));
        assert!(!is_newer("nightly", "2.0.0"));
        assert!(!is_newer("2.0.0", "garbage"));
    }

    #[test]
    fn reads_github_answers() {
        let json = r###"{"tag_name":"v2.1.0","html_url":"https://github.com/GrimTekk/Cinder-Clipping/releases/tag/v2.1.0",
            "body":"## What's new\n- **Clip keys** for clips.\n- Faster `saves`\n* Per-game folders\n- Fourth","draft":false}"###;
        let r = parse_latest(json).unwrap();
        assert_eq!(r.version, "2.1.0");
        assert!(r.url.ends_with("v2.1.0"));
        assert_eq!(r.highlights, vec!["Clip keys for clips", "Faster saves", "Per-game folders"]);
        assert!(parse_latest(r#"{"message":"Not Found"}"#).is_err());
        assert!(parse_latest(r#"{"tag_name":"latest"}"#).is_err());
    }
}
