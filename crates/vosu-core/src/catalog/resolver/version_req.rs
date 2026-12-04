use super::Failure;
use vosu_plugin_api::{covers, manifest::Requirement};

#[inline]
pub(super) fn same_str(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.as_bytes().last() == b.as_bytes().last() && a == b
}
/// Fast version matcher avoiding repeated `parse_capability` heap allocations
/// when a candidate's provided id exactly equals an already-parsed requirement id.
pub(super) enum FastVersionReq {
    Game,
    Any,
    CaretMajor(u64),
    Semver(semver::VersionReq),
}
impl FastVersionReq {
    pub(super) fn for_requirement(requirement: &Requirement) -> Result<Self, Failure> {
        if requirement.id.starts_with("game:") {
            return Ok(Self::Game);
        }
        Self::parse_non_game(&requirement.raw_version).map_err(|_| Failure::InvalidInput)
    }

    pub(super) fn parse_non_game(raw: &str) -> Result<Self, semver::Error> {
        if raw == "*" {
            return Ok(Self::Any);
        }
        if let Some(rest) = raw.strip_prefix('^')
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
            && (rest.len() == 1 || !rest.starts_with('0'))
            && let Ok(major) = rest.parse::<u64>()
        {
            return Ok(Self::CaretMajor(major));
        }
        Ok(Self::Semver(semver::VersionReq::parse(raw)?))
    }

    #[inline]
    pub(super) fn matches_version(&self, provided_version: &str) -> bool {
        match self {
            Self::Game => provided_version == "*",
            Self::Any => {
                parse_plain_semver_major(provided_version).is_some()
                    || semver::Version::parse(provided_version).is_ok_and(|v| v.pre.is_empty())
            }
            Self::CaretMajor(major) => {
                if let Some(parsed_major) = parse_plain_semver_major(provided_version) {
                    parsed_major == *major
                } else {
                    semver::Version::parse(provided_version)
                        .is_ok_and(|v| v.major == *major && v.pre.is_empty())
                }
            }
            Self::Semver(req) => {
                semver::Version::parse(provided_version).is_ok_and(|v| req.matches(&v))
            }
        }
    }

    #[inline]
    pub(super) fn satisfied_by(
        &self,
        requirement: &Requirement,
        provided_id: &str,
        provided_version: &str,
    ) -> bool {
        if same_str(provided_id, &requirement.id) {
            self.matches_version(provided_version)
        } else {
            covers(provided_id, &requirement.id)
                && requirement.satisfied_by(provided_id, provided_version)
        }
    }
}

#[inline]
fn parse_semver_num(bytes: &[u8], i: &mut usize) -> Option<u64> {
    let first = *bytes.get(*i)?;
    if !first.is_ascii_digit() {
        return None;
    }
    *i += 1;
    if first == b'0' {
        if bytes.get(*i).is_some_and(u8::is_ascii_digit) {
            return None;
        }
        return Some(0);
    }
    let mut value = u64::from(first - b'0');
    while let Some(&b) = bytes.get(*i) {
        if !b.is_ascii_digit() {
            break;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
        *i += 1;
    }
    Some(value)
}

#[inline]
fn parse_plain_semver_major(s: &str) -> Option<u64> {
    let bytes = s.as_bytes();
    let mut i = 0;
    let major = parse_semver_num(bytes, &mut i)?;
    if bytes.get(i) != Some(&b'.') {
        return None;
    }
    i += 1;
    parse_semver_num(bytes, &mut i)?;
    if bytes.get(i) != Some(&b'.') {
        return None;
    }
    i += 1;
    parse_semver_num(bytes, &mut i)?;
    (i == bytes.len()).then_some(major)
}
