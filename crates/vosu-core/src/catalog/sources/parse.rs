//! Exact source identities are authority keys; parsed fetch conveniences are not aliases.
use serde::{Deserialize, Serialize};
use url::Url;

pub const MAX_SOURCES: usize = 32;
pub const MAX_SOURCE_BYTES: usize = 8192;
pub const OFFICIAL_SOURCES: [&str; 3] = [
    "18-lab-dev/vosu-tools",
    "18-lab-dev/vosulay",
    "18-lab-dev/vosu-overlays",
];

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceIdentity(String);
impl SourceIdentity {
    pub fn parse(value: impl Into<String>) -> Result<ParsedSource, SourceParseError> {
        parse(value.into())
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn is_official(&self) -> bool {
        self.is_allowlisted() || self.is_official_fixture()
    }

    /// Production allowlist only; the fixture switch never changes disk settings.
    pub(crate) fn is_allowlisted(&self) -> bool {
        let s = self.as_str();
        s.as_bytes().first() == Some(&b'1') && OFFICIAL_SOURCES.contains(&s)
    }

    pub(crate) fn is_official_fixture(&self) -> bool {
        #[cfg(all(feature = "test-harness", debug_assertions))]
        if let Some(fixture) = OFFICIAL_FIXTURE.as_ref() {
            return self == fixture;
        }
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSource {
    pub identity: SourceIdentity,
    pub location: SourceLocation,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceLocation {
    Static {
        url: Url,
    },
    GitHub {
        owner: String,
        repo: String,
        tag: Option<String>,
    },
    Repository {
        origin: Url,
        project_path: String,
    },
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forge {
    GitHub,
    GitLab,
    Gitea,
    Static,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SourceParseError {
    #[error("catalog source cannot be empty")]
    Empty,
    #[error("catalog source exceeds maximum length")]
    TooLong,
    #[error("catalog source cannot contain whitespace or control characters")]
    InvalidCharacters,
    #[error("catalog source URL is not valid")]
    InvalidUrl,
    #[error("catalog source URL must use https://")]
    SchemeNotHttps,
    #[error("catalog source URL must include a host")]
    MissingHost,
    #[error("catalog source URL cannot contain credentials")]
    CredentialsNotAllowed,
    #[error("catalog source URL cannot contain a query string or fragment")]
    QueryOrFragmentNotAllowed,
    #[error("catalog source URL cannot contain backslashes")]
    BackslashNotAllowed,
    #[error("catalog source path cannot contain '.', '..', empty segments, or invalid characters")]
    InvalidPath,
    #[error(
        "GitHub URL must be https://github.com/owner/repo, .../releases, .../releases/latest, .../releases/tag/<tag>, or .../catalog-v2.json"
    )]
    InvalidGitHubUrl,
    #[error(
        "catalog source must be owner/repo[@tag], an https:// repository URL, or a catalog-v2.json URL"
    )]
    InvalidShorthand,
    #[error("catalog source tag cannot be empty, contain '@', or use path traversal")]
    InvalidTag,
}

fn component(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

fn valid_url_tag(tag: &str) -> bool {
    !tag.is_empty()
        && !tag.contains('@')
        && !tag.contains('%')
        && tag
            .split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != "..")
}

fn parse_github_path(raw_path: &str) -> Result<SourceLocation, SourceParseError> {
    let trimmed = raw_path.strip_suffix('/').unwrap_or(raw_path);
    let (owner, rest) = trimmed
        .split_once('/')
        .ok_or(SourceParseError::InvalidGitHubUrl)?;
    if !component(owner) {
        return Err(SourceParseError::InvalidPath);
    }
    let (repo_segment, after_repo) = match rest.split_once('/') {
        Some((segment, tail)) => (segment, Some(tail)),
        None => (rest, None),
    };
    if let Some((repo_raw, tag_head)) = repo_segment.split_once('@') {
        let repo = repo_raw.strip_suffix(".git").unwrap_or(repo_raw);
        if !component(repo) {
            return Err(SourceParseError::InvalidPath);
        }
        let tag = match after_repo {
            Some(tail) => format!("{tag_head}/{tail}"),
            None => tag_head.to_owned(),
        };
        if !valid_url_tag(&tag) {
            return Err(SourceParseError::InvalidTag);
        }
        return Ok(SourceLocation::GitHub {
            owner: owner.to_owned(),
            repo: repo.to_owned(),
            tag: Some(tag),
        });
    }
    let repo = repo_segment.strip_suffix(".git").unwrap_or(repo_segment);
    if !component(repo) {
        return Err(SourceParseError::InvalidPath);
    }
    match after_repo {
        None | Some("releases" | "releases/latest") => Ok(SourceLocation::GitHub {
            owner: owner.to_owned(),
            repo: repo.to_owned(),
            tag: None,
        }),
        Some(tail) => {
            let Some(tag) = tail.strip_prefix("releases/tag/") else {
                return Err(SourceParseError::InvalidGitHubUrl);
            };
            if !valid_url_tag(tag) {
                return Err(SourceParseError::InvalidTag);
            }
            Ok(SourceLocation::GitHub {
                owner: owner.to_owned(),
                repo: repo.to_owned(),
                tag: Some(tag.to_owned()),
            })
        }
    }
}

fn parse(value: String) -> Result<ParsedSource, SourceParseError> {
    if value.is_empty() {
        return Err(SourceParseError::Empty);
    }
    if value.len() > MAX_SOURCE_BYTES {
        return Err(SourceParseError::TooLong);
    }
    if value.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(SourceParseError::InvalidCharacters);
    }
    let location = if value.contains("://") {
        let url = Url::parse(&value).map_err(|_| SourceParseError::InvalidUrl)?;
        // Reject even empty userinfo and URL-parser path normalization conveniences.
        let authority = value
            .split_once("://")
            .ok_or(SourceParseError::InvalidUrl)?
            .1
            .split(['/', '?', '#'])
            .next()
            .ok_or(SourceParseError::InvalidUrl)?;
        if url.scheme() != "https" {
            return Err(SourceParseError::SchemeNotHttps);
        }
        if url.host_str().is_none() {
            return Err(SourceParseError::MissingHost);
        }
        if authority.contains('@') || !url.username().is_empty() || url.password().is_some() {
            return Err(SourceParseError::CredentialsNotAllowed);
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(SourceParseError::QueryOrFragmentNotAllowed);
        }
        if value.contains('\\') {
            return Err(SourceParseError::BackslashNotAllowed);
        }
        if url.path().ends_with("/catalog-v2.json") {
            SourceLocation::Static { url }
        } else {
            let raw_path = value
                .split_once("://")
                .ok_or(SourceParseError::InvalidUrl)?
                .1
                .split_once('/')
                .map_or("", |(_, path)| path);
            if url.host_str() == Some("github.com") && url.port().is_none() {
                parse_github_path(raw_path)?
            } else {
                let path = raw_path.strip_suffix('/').unwrap_or(raw_path);
                let path = path.strip_suffix(".git").unwrap_or(path);
                if path.split('/').count() < 2 || !path.split('/').all(component) {
                    return Err(SourceParseError::InvalidPath);
                }
                let mut origin = url;
                origin.set_path("/");
                SourceLocation::Repository {
                    origin,
                    project_path: path.to_owned(),
                }
            }
        }
    } else {
        let (repository, tag) = value
            .split_once('@')
            .map_or((value.as_str(), None), |(repository, tag)| {
                (repository, Some(tag))
            });
        let (owner, repo) = repository
            .split_once('/')
            .ok_or(SourceParseError::InvalidShorthand)?;
        if !component(owner) || !component(repo) {
            return Err(SourceParseError::InvalidShorthand);
        }
        if tag.is_some_and(|tag| tag.is_empty() || tag.contains('@')) {
            return Err(SourceParseError::InvalidTag);
        }
        SourceLocation::GitHub {
            owner: owner.into(),
            repo: repo.into(),
            tag: tag.map(str::to_owned),
        }
    };
    Ok(ParsedSource {
        identity: SourceIdentity(value),
        location,
    })
}

#[cfg(any(test, feature = "test-harness"))]
pub(crate) const HARNESS_HOST: &str = "catalog.invalid";

#[cfg(feature = "test-harness")]
pub(crate) fn harness_socket() -> Option<std::net::SocketAddr> {
    std::env::var("VOSU_CATALOG_TEST_SOCKET")
        .ok()?
        .parse::<std::net::SocketAddr>()
        .ok()
        .filter(|socket| socket.ip().is_loopback() && socket.port() != 0)
}

#[cfg(all(feature = "test-harness", debug_assertions))]
static OFFICIAL_FIXTURE: std::sync::LazyLock<Option<SourceIdentity>> =
    std::sync::LazyLock::new(|| {
        let source = fixture_source(
            std::env::var("VOSU_TEST_OFFICIAL_CATALOG").ok()?,
            harness_socket()?,
            cfg!(debug_assertions),
        )?;
        tracing::info!(
            source = source.as_str(),
            trust = "official-fixture",
            fixture = true,
            "enabled test catalog authority"
        );
        Some(source)
    });

#[cfg(any(test, all(feature = "test-harness", debug_assertions)))]
fn fixture_source(
    value: String,
    socket: std::net::SocketAddr,
    debug_build: bool,
) -> Option<SourceIdentity> {
    if !(debug_build && cfg!(feature = "test-harness") && socket.ip().is_loopback())
        || socket.port() == 0
    {
        return None;
    }
    let parsed = SourceIdentity::parse(value).ok()?;
    // Match the transport's exact scheme and host spelling as well as its port.
    let authority = format!("https://{HARNESS_HOST}:{}/", socket.port());
    match parsed.location {
        SourceLocation::Static { url }
            if url.port_or_known_default() == Some(socket.port())
                && parsed.identity.as_str().starts_with(&authority) =>
        {
            Some(parsed.identity)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_catalog_switch_requires_debug_harness_and_the_exact_loopback_authority() {
        let source = "https://catalog.invalid:8111/fixtures/catalog-v2.json";
        let loopback = "127.0.0.1:8111".parse().unwrap();
        assert!(fixture_source(source.into(), loopback, false).is_none());
        let selected = fixture_source(source.into(), loopback, true);
        if cfg!(feature = "test-harness") {
            assert_eq!(selected.unwrap().as_str(), source);
        } else {
            assert!(selected.is_none());
        }
        for bad in [
            "18-lab-dev/vosu-tools",
            "https://catalog.invalid:8112/fixtures/catalog-v2.json",
            "https://CATALOG.INVALID:8111/fixtures/catalog-v2.json",
            "https://catalog.invalid:8111/fixtures/project",
            "https://outside.example:8111/fixtures/catalog-v2.json",
        ] {
            assert!(
                fixture_source(bad.into(), loopback, true).is_none(),
                "{bad}"
            );
        }
        assert!(fixture_source(source.into(), "192.0.2.1:8111".parse().unwrap(), true).is_none());
    }
    #[test]
    fn sources_parse_all_forms_without_authority_aliases() {
        for source in [
            "18-lab-dev/vosu-tools",
            "18-lab-dev/vosu-tools@v2/rc+1",
            "https://github.com/18-lab-dev/vosu-tools.git/",
            "https://gitlab.com/group/nested/project",
            "https://host.example/a/catalog-v2.json",
        ] {
            let parsed = SourceIdentity::parse(source).unwrap();
            assert_eq!(parsed.identity.as_str(), source);
            assert_eq!(parsed.identity.is_official(), source == OFFICIAL_SOURCES[0]);
        }
        let parsed = SourceIdentity::parse("https://gitlab.com/group/nested/project.git/").unwrap();
        assert!(
            matches!(parsed.location, SourceLocation::Repository { project_path, .. } if project_path == "group/nested/project")
        );
    }
    #[test]
    fn sources_reject_unsafe_and_ambiguous_forms() {
        for source in [
            "http://host/a/b",
            "https://u:p@host/a/b",
            "https://@host/a/b",
            "https://host/a/b?",
            "https://host/a/b#",
            "https://host/a/../b",
            "https://host/a/b//",
            "a/b/c",
            "a/b@",
            "a/b@@tag",
            " a/b",
            "https://host/a/%2f",
        ] {
            assert!(SourceIdentity::parse(source).is_err(), "{source}");
        }
    }
    #[test]
    fn sources_static_suffix_is_exact() {
        assert!(matches!(
            SourceIdentity::parse("https://host/a/catalog-v2.json")
                .unwrap()
                .location,
            SourceLocation::Static { .. }
        ));
        for source in [
            "https://host/a/catalog-v2.json/",
            "https://host/a/Catalog-v2.json",
            "https://host/a/catalog-v2.json.git",
        ] {
            assert!(matches!(
                SourceIdentity::parse(source).unwrap().location,
                SourceLocation::Repository { .. }
            ));
        }
    }

    #[test]
    fn github_release_and_tag_urls_parse_without_aliasing_official_authority() {
        let cases = [
            (
                "https://github.com/18-lab-dev/vosu-tools/releases/tag/v2.0.0",
                "18-lab-dev",
                "vosu-tools",
                Some("v2.0.0"),
            ),
            (
                "https://github.com/18-lab-dev/vosu-tools/releases/tag/v2/rc+1/",
                "18-lab-dev",
                "vosu-tools",
                Some("v2/rc+1"),
            ),
            (
                "https://github.com/18-lab-dev/vosu-tools/releases/latest",
                "18-lab-dev",
                "vosu-tools",
                None,
            ),
            (
                "https://github.com/18-lab-dev/vosu-tools/releases/latest/",
                "18-lab-dev",
                "vosu-tools",
                None,
            ),
            (
                "https://github.com/18-lab-dev/vosu-tools/releases",
                "18-lab-dev",
                "vosu-tools",
                None,
            ),
            (
                "https://github.com/18-lab-dev/vosu-tools/releases/",
                "18-lab-dev",
                "vosu-tools",
                None,
            ),
            (
                "https://github.com/18-lab-dev/vosu-tools@v2.1.0",
                "18-lab-dev",
                "vosu-tools",
                Some("v2.1.0"),
            ),
            (
                "https://github.com/18-lab-dev/vosu-tools.git@v2.1.0/",
                "18-lab-dev",
                "vosu-tools",
                Some("v2.1.0"),
            ),
            (
                "https://github.com/18-lab-dev/vosu-tools.git/",
                "18-lab-dev",
                "vosu-tools",
                None,
            ),
            (
                "https://github.com/18-lab-dev/vosu-tools/",
                "18-lab-dev",
                "vosu-tools",
                None,
            ),
        ];
        for (input, expected_owner, expected_repo, expected_tag) in cases {
            let parsed = SourceIdentity::parse(input).unwrap();
            assert_eq!(parsed.identity.as_str(), input);
            assert!(
                !parsed.identity.is_official(),
                "pasted URL must not alias official identity: {input}"
            );
            assert_eq!(
                parsed.location,
                SourceLocation::GitHub {
                    owner: expected_owner.into(),
                    repo: expected_repo.into(),
                    tag: expected_tag.map(str::to_owned),
                },
                "{input}"
            );
        }
        // Static catalog URL on github.com remains Static.
        assert!(matches!(
            SourceIdentity::parse("https://github.com/alice/catalog/catalog-v2.json")
                .unwrap()
                .location,
            SourceLocation::Static { .. }
        ));
    }

    #[test]
    fn parse_errors_are_specific_and_redact_credentials_and_queries() {
        assert_eq!(SourceIdentity::parse(""), Err(SourceParseError::Empty));
        assert_eq!(
            SourceIdentity::parse("http://github.com/a/b"),
            Err(SourceParseError::SchemeNotHttps)
        );
        let secret_url = "https://alice:supersecret@github.com/a/b";
        let err = SourceIdentity::parse(secret_url).unwrap_err();
        assert_eq!(err, SourceParseError::CredentialsNotAllowed);
        assert!(!err.to_string().contains("supersecret"));
        let query_url = "https://github.com/a/b?token=secret123";
        let err = SourceIdentity::parse(query_url).unwrap_err();
        assert_eq!(err, SourceParseError::QueryOrFragmentNotAllowed);
        assert!(!err.to_string().contains("secret123"));
        for bad in [
            "https://github.com/a/b/releases/tag/",
            "https://github.com/a/b/releases/tag/../other",
            "https://github.com/a/b/releases/tag/v1%2f",
            "https://github.com/a/b/releases/tag/v1@v2",
            "https://github.com/a/b/tree/main",
            "https://github.com/a/b@",
            "https://github.com/a/b@@v1",
            "https://github.com/a/b//",
        ] {
            assert!(SourceIdentity::parse(bad).is_err(), "{bad}");
        }
    }
}
