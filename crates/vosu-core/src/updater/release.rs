use super::*;

#[derive(Deserialize)]
pub(super) struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Deserialize)]
pub(super) struct GithubAsset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
}

/// Validate GitHub's authoritative latest-release response.
///
/// Equality and downgrade both return `Latest`; only a strictly newer stable
/// version is installable.  The historical `-forced` marker suppresses the
/// automatic updater rather than being interpreted as semver. A newer release
/// whose major version exceeds `current`'s is never installable without
/// `major_consent`: without it, it is reported as `MajorAvailable` instead of
/// being validated against its release asset.
pub fn parse_latest_release(
    json: &[u8],
    current: &Version,
    platform: &str,
    major_consent: bool,
) -> Result<ReleaseDecision, UpdateError> {
    let release: GithubRelease = serde_json::from_slice(json)?;
    if current.to_string().contains("-forced") {
        return Ok(ReleaseDecision::SuppressedForced);
    }
    if release.draft || release.prerelease {
        return Ok(ReleaseDecision::Latest(current.clone()));
    }
    let tag = release
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&release.tag_name);
    if tag.starts_with('v') {
        return Err(UpdateError::Metadata(
            "tag has more than one leading v".into(),
        ));
    }
    let version = Version::parse(tag)
        .map_err(|error| UpdateError::Metadata(format!("invalid tag_name: {error}")))?;
    if !version.pre.is_empty() {
        return Ok(ReleaseDecision::Latest(current.clone()));
    }
    if version <= *current {
        return Ok(ReleaseDecision::Latest(current.clone()));
    }
    if version.major > current.major && !major_consent {
        return Ok(ReleaseDecision::MajorAvailable(MajorRelease {
            version,
            release_url: release.html_url,
        }));
    }

    validate_release_asset(&release, version, platform)
}

/// Validate a GitHub releases list (`GET /releases?per_page=10`).
///
/// Prerelease builds (`!current.pre.is_empty()`) pick the highest valid SemVer
/// non-draft release — including both newer prereleases and stable releases
/// (e.g. `2.0.0-alpha.2` -> `2.0.0-alpha.3` or `2.0.0`). Stable builds strictly
/// ignore prerelease entries even if passed a releases list.
pub fn parse_release_list(
    json: &[u8],
    current: &Version,
    platform: &str,
    major_consent: bool,
) -> Result<ReleaseDecision, UpdateError> {
    let releases: Vec<GithubRelease> = serde_json::from_slice(json)?;
    if is_forced_version(current) {
        return Ok(ReleaseDecision::SuppressedForced);
    }
    select_highest_release(releases, current, platform, major_consent)
}

fn parse_release_response(
    json: &[u8],
    current: &Version,
    platform: &str,
    major_consent: bool,
) -> Result<ReleaseDecision, UpdateError> {
    if current.pre.is_empty() {
        return parse_latest_release(json, current, platform, major_consent);
    }
    if is_forced_version(current) {
        return Ok(ReleaseDecision::SuppressedForced);
    }
    let trimmed = json
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .map_or(&[][..], |index| &json[index..]);
    if trimmed.starts_with(b"[") {
        parse_release_list(json, current, platform, major_consent)
    } else {
        let release: GithubRelease = serde_json::from_slice(json)?;
        select_highest_release(vec![release], current, platform, major_consent)
    }
}

fn select_highest_release(
    releases: Vec<GithubRelease>,
    current: &Version,
    platform: &str,
    major_consent: bool,
) -> Result<ReleaseDecision, UpdateError> {
    let allow_prerelease = !current.pre.is_empty();
    let mut best: Option<(Version, GithubRelease)> = None;
    for release in releases {
        if release.draft {
            continue;
        }
        if !allow_prerelease && release.prerelease {
            continue;
        }
        let tag = release
            .tag_name
            .strip_prefix('v')
            .unwrap_or(&release.tag_name);
        if tag.starts_with('v') {
            continue;
        }
        let Ok(version) = Version::parse(tag) else {
            continue;
        };
        if !allow_prerelease && !version.pre.is_empty() {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|(best_version, _)| version > *best_version)
        {
            best = Some((version, release));
        }
    }
    let Some((version, release)) = best else {
        return Ok(ReleaseDecision::Latest(current.clone()));
    };
    if version <= *current {
        return Ok(ReleaseDecision::Latest(current.clone()));
    }
    if version.major > current.major && !major_consent {
        return Ok(ReleaseDecision::MajorAvailable(MajorRelease {
            version,
            release_url: release.html_url,
        }));
    }
    validate_release_asset(&release, version, platform)
}

fn validate_release_asset(
    release: &GithubRelease,
    version: Version,
    platform: &str,
) -> Result<ReleaseDecision, UpdateError> {
    let expected = format!("vosu-{platform}-v{version}.zip");
    let mut matches = release.assets.iter().filter(|asset| asset.name == expected);
    let Some(asset) = matches.next() else {
        return Ok(ReleaseDecision::NoFiles);
    };
    if matches.next().is_some() {
        return Err(UpdateError::Metadata(
            "duplicate exact release asset".into(),
        ));
    }
    let digest_text = asset
        .digest
        .as_deref()
        .ok_or_else(|| UpdateError::Metadata("release asset has no SHA-256 digest".into()))?;
    let digest_text = digest_text
        .strip_prefix("sha256:")
        .ok_or_else(|| UpdateError::Metadata("asset digest is not sha256".into()))?;
    let digest = decode_digest(digest_text)?;
    Ok(ReleaseDecision::Update(ValidatedRelease {
        version,
        archive_url: asset.browser_download_url.clone(),
        digest,
        asset_name: expected,
    }))
}

pub(super) fn decode_digest(value: &str) -> Result<[u8; 32], UpdateError> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(UpdateError::Metadata("malformed SHA-256 digest".into()));
    }
    let mut output = [0; 32];
    for (index, pair) in value.as_bytes().chunks_exact(2).enumerate() {
        let text = std::str::from_utf8(pair).expect("ASCII was checked");
        output[index] = u8::from_str_radix(text, 16)
            .map_err(|_| UpdateError::Metadata("malformed SHA-256 digest".into()))?;
    }
    Ok(output)
}
/// Apply the source startup policy without weakening the explicit update route:
/// development/test builds publish the package version without touching the
/// network, while production always checks the authoritative release and only
/// prepares it when the effective `--update`/configuration decision is true.
#[expect(
    clippy::too_many_arguments,
    reason = "this public entry point keeps its explicit startup-policy and update inputs for API stability"
)]
pub async fn check_startup_and_prepare<'a, P: UpdatePlatform>(
    enabled: bool,
    program_dir: &Path,
    target: &Path,
    current: &Version,
    platform_name: &str,
    release_api: &str,
    platform: &'a P,
    client: &StreamingClient,
    cancel: &CancellationToken,
) -> Result<UpdateCheck<'a, P>, UpdateError> {
    if !startup_uses_remote_release() {
        return Ok(UpdateCheck::Latest(current.clone()));
    }
    check_release_and_prepare(ReleaseCheckRequest {
        prepare_available: enabled,
        // Startup never has an interactive consent step; a major release is
        // always just reported here, never installed.
        major_consent: false,
        program_dir,
        target,
        current,
        platform_name,
        release_api,
        platform,
        client,
        cancel,
    })
    .await
}

/// Explicit update requests always consult the authoritative release endpoint,
/// including in development builds where a local harness may exercise the
/// route. Startup callers should use [`check_startup_and_prepare`] instead.
#[expect(
    clippy::too_many_arguments,
    reason = "this public entry point keeps its explicit update inputs for API stability"
)]
pub async fn check_latest_and_prepare<'a, P: UpdatePlatform>(
    program_dir: &Path,
    target: &Path,
    current: &Version,
    platform_name: &str,
    release_api: &str,
    platform: &'a P,
    client: &StreamingClient,
    cancel: &CancellationToken,
    major_consent: bool,
) -> Result<UpdateCheck<'a, P>, UpdateError> {
    check_release_and_prepare(ReleaseCheckRequest {
        prepare_available: true,
        major_consent,
        program_dir,
        target,
        current,
        platform_name,
        release_api,
        platform,
        client,
        cancel,
    })
    .await
}

/// Grouped inputs for [`check_release_and_prepare`]; keeps policy forwarding
/// explicit and aligned with the two public entry points without a long
/// positional parameter list.
pub(super) struct ReleaseCheckRequest<'a, 'b, P: UpdatePlatform> {
    pub(super) prepare_available: bool,
    /// Explicit consent to install a release whose major version exceeds
    /// the running build's; startup never supplies it.
    pub(super) major_consent: bool,
    pub(super) program_dir: &'b Path,
    pub(super) target: &'b Path,
    pub(super) current: &'b Version,
    pub(super) platform_name: &'b str,
    pub(super) release_api: &'b str,
    pub(super) platform: &'a P,
    pub(super) client: &'b StreamingClient,
    pub(super) cancel: &'b CancellationToken,
}

/// Non-mutating release check against GitHub (or a test endpoint). Never opens
/// an update transaction or writes to disk.
pub async fn check_available_release(
    current: &Version,
    platform_name: &str,
    release_api: &str,
    client: &StreamingClient,
    cancel: &CancellationToken,
    major_consent: bool,
) -> Result<ReleaseDecision, UpdateError> {
    const MAX_RELEASE_METADATA_BYTES: u64 = 1024 * 1024;
    if is_forced_version(current) {
        return Ok(ReleaseDecision::SuppressedForced);
    }
    let user_agent = user_agent(current);
    let metadata_client = client.clone().with_deadlines_and_limits(
        vosu_net::streaming::Deadlines::default(),
        vosu_net::streaming::DownloadLimits {
            max_bytes: MAX_RELEASE_METADATA_BYTES,
            max_redirects: 5,
        },
    );
    let response = metadata_client
        .request_bytes(release_api, &user_agent, cancel)
        .await
        .map_err(|error| match error {
            NetworkError::TooLarge(_) => {
                UpdateError::Metadata("release metadata exceeds 1 MiB".into())
            }
            other => UpdateError::Network(other),
        })?;
    if !(200..300).contains(&response.status) {
        return Err(NetworkError::Status(response.status).into());
    }
    if cancel.is_cancelled() {
        return Err(NetworkError::Cancelled.into());
    }
    if response.body.len() as u64 > MAX_RELEASE_METADATA_BYTES {
        return Err(UpdateError::Metadata(
            "release metadata exceeds 1 MiB".into(),
        ));
    }
    parse_release_response(&response.body, current, platform_name, major_consent)
}

pub(super) async fn check_release_and_prepare<'a, 'b, P: UpdatePlatform>(
    request: ReleaseCheckRequest<'a, 'b, P>,
) -> Result<UpdateCheck<'a, P>, UpdateError> {
    let ReleaseCheckRequest {
        prepare_available,
        major_consent,
        program_dir,
        target,
        current,
        platform_name,
        release_api,
        platform,
        client,
        cancel,
    } = request;
    let user_agent = user_agent(current);
    match check_available_release(
        current,
        platform_name,
        release_api,
        client,
        cancel,
        major_consent,
    )
    .await?
    {
        ReleaseDecision::Latest(version) => Ok(UpdateCheck::Latest(version)),
        ReleaseDecision::NoFiles => Ok(UpdateCheck::NoFiles),
        ReleaseDecision::SuppressedForced => Ok(UpdateCheck::SuppressedForced),
        ReleaseDecision::MajorAvailable(release) => Ok(UpdateCheck::MajorAvailable(release)),
        ReleaseDecision::Update(release) if prepare_available => {
            let guard = TransactionGuard::begin(program_dir, target, platform)?;
            Ok(UpdateCheck::Prepared(
                prepare_update(guard, release, client, &user_agent, cancel).await?,
            ))
        }
        ReleaseDecision::Update(release) => Ok(UpdateCheck::Available(release.version)),
    }
}

pub(super) fn startup_uses_remote_release() -> bool {
    !cfg!(any(test, debug_assertions))
}

pub(super) fn is_forced_version(current: &Version) -> bool {
    current.to_string().contains("-forced")
}
