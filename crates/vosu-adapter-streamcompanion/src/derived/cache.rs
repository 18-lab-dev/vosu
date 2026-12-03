use crate::{Error, view::View};
use vosu_osu_calc::beatmap::{AppliedMod, ModSet, Ruleset, ScoringMode};
use vosu_osu_model::{mods_checksum, mods_for_calculation, states::CalculateMods};
use vosu_plugin_api::CborValue;
use vosu_surface::state::{CapturedSelection, IdentifiedSession};

/// A selected resource is authority only when the surface requester authorizes it.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartKey {
    pub(crate) session: String,
    pub(crate) generation: u64,
    pub(crate) owner: String,
    pub(crate) owner_instance: u64,
    pub(crate) token: String,
    pub(crate) mode: Ruleset,
    pub(crate) mods: ModSet,
    pub(crate) scoring: ScoringMode,
    pub(crate) audio_length: Option<u64>,
}
impl ChartKey {
    /// Inspect dependencies without starting, retrying or retaining chart work.
    pub fn from_view(view: &View) -> Result<Option<Self>, Error> {
        Job::from_view(view).map(|job| job.map(|job| job.key))
    }
}
#[derive(Clone)]
pub(crate) struct Job {
    pub key: ChartKey,
    pub session: IdentifiedSession,
}
impl Job {
    pub fn from_view(view: &View) -> Result<Option<Self>, Error> {
        let session = view.capture.session.clone().ok_or(Error::NotReady)?;
        let Some(entry) = view
            .capture
            .values
            .iter()
            .find(|e| e.ns == "vosu.chart" && e.pointer == "/resources/file")
        else {
            return Ok(None);
        };
        if entry.error.is_some() {
            return Ok(None);
        }
        let Some(value) = entry
            .value
            .as_ref()
            .filter(|v| !matches!(v, CborValue::Null))
        else {
            return Ok(None);
        };
        #[derive(serde::Deserialize)]
        struct Reference {
            url: String,
        }
        let reference: Reference = value
            .deserialized()
            .map_err(|e| Error::Source(e.to_string()))?;
        let token = reference
            .url
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .ok_or(Error::NotReady)?
            .to_owned();
        let scoring = match session.variant.as_str() {
            "stable" => ScoringMode::Stable,
            "lazer" => ScoringMode::Lazer,
            _ => return Err(Error::Source("unknown chart scoring variant".into())),
        };
        let mode = view
            .mode()
            .and_then(|m| u8::try_from(m).ok())
            .and_then(Ruleset::from_id)
            .ok_or(Error::NotReady)?;
        let sanitized = mods_for_calculation(&view.play.mods.array, scoring == ScoringMode::Lazer);
        let mods = sanitized
            .iter()
            .map(|m| {
                Ok(AppliedMod {
                    acronym: m.acronym.clone(),
                    settings_json: m
                        .settings
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()
                        .map_err(|e| Error::Source(e.to_string()))?,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mods = ModSet::new(mods_checksum(&sanitized), mods, view.play.mods.rate)
            .map_err(|e| Error::Source(e.to_string()))?;
        Ok(Some(Self {
            key: ChartKey {
                session: session.session.clone(),
                generation: session.generation,
                owner: session.owner.clone(),
                owner_instance: session.owner_instance,
                token,
                mode,
                mods,
                scoring,
                audio_length: view.metadata.time.mp3_length.map(f64::to_bits),
            },
            session,
        }))
    }

    pub fn from_capture(capture: &CapturedSelection) -> Result<Option<Self>, Error> {
        let session = capture.session.clone().ok_or(Error::NotReady)?;
        let Some(entry) = capture
            .values
            .iter()
            .find(|e| e.ns == "vosu.chart" && e.pointer == "/resources/file")
        else {
            return Ok(None);
        };
        if entry.error.is_some() {
            return Ok(None);
        }
        let Some(value) = entry
            .value
            .as_ref()
            .filter(|v| !matches!(v, CborValue::Null))
        else {
            return Ok(None);
        };
        let url = match value {
            CborValue::Map(fields) => fields
                .iter()
                .find_map(|(k, v)| (k.as_text() == Some("url")).then_some(v))
                .and_then(CborValue::as_text)
                .ok_or_else(|| Error::Source("missing chart reference url".into()))?,
            _ => return Err(Error::Source("invalid chart reference".into())),
        };
        let token = url
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .ok_or(Error::NotReady)?
            .to_owned();
        let scoring = match session.variant.as_str() {
            "stable" => ScoringMode::Stable,
            "lazer" => ScoringMode::Lazer,
            _ => return Err(Error::Source("unknown chart scoring variant".into())),
        };
        let raw_status = lookup_opt_i64(capture, "/session/state")?.ok_or(Error::NotReady)?;
        let mode_num = match raw_status {
            2 => lookup_opt_i64(capture, "/play/mode")?,
            7 => lookup_opt_i64(capture, "/result/mode")?,
            _ => lookup_beatmap_field(capture, "selectionMode")
                .and_then(|v| match v {
                    CborValue::Null => None,
                    CborValue::Integer(n) => i64::try_from(*n).ok(),
                    _ => None,
                }),
        };
        let mode = mode_num
            .and_then(|m| u8::try_from(m).ok())
            .and_then(Ruleset::from_id)
            .ok_or(Error::NotReady)?;
        let mods_val = lookup_pointer(capture, "/play/mods")?;
        let calc_mods: CalculateMods = mods_val
            .deserialized()
            .map_err(|e| Error::Source(e.to_string()))?;
        let sanitized = mods_for_calculation(&calc_mods.array, scoring == ScoringMode::Lazer);
        let mods = sanitized
            .iter()
            .map(|m| {
                Ok(AppliedMod {
                    acronym: m.acronym.clone(),
                    settings_json: m
                        .settings
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()
                        .map_err(|e| Error::Source(e.to_string()))?,
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mods = ModSet::new(mods_checksum(&sanitized), mods, calc_mods.rate)
            .map_err(|e| Error::Source(e.to_string()))?;
        let audio_length = lookup_beatmap_field(capture, "time")
            .and_then(|v| match v {
                CborValue::Map(fields) => fields
                    .iter()
                    .find_map(|(k, v)| (k.as_text() == Some("mp3Length")).then_some(v)),
                _ => None,
            })
            .and_then(|v| match v {
                CborValue::Float(n) => Some(*n),
                CborValue::Integer(n) => Some(i128::from(*n) as f64),
                _ => None,
            })
            .map(f64::to_bits);
        Ok(Some(Self {
            key: ChartKey {
                session: session.session.clone(),
                generation: session.generation,
                owner: session.owner.clone(),
                owner_instance: session.owner_instance,
                token,
                mode,
                mods,
                scoring,
                audio_length,
            },
            session,
        }))
    }
}

fn lookup_pointer<'a>(
    capture: &'a CapturedSelection,
    pointer: &str,
) -> Result<&'a CborValue, Error> {
    let entry = capture
        .values
        .iter()
        .filter(|entry| {
            entry.ns == "vosu.osu"
                && (entry.pointer == pointer
                    || pointer
                        .strip_prefix(&entry.pointer)
                        .is_some_and(|rest| rest.starts_with('/')))
        })
        .max_by_key(|entry| entry.pointer.len())
        .ok_or(Error::NotReady)?;
    if entry.error.is_some() {
        return Err(Error::NotReady);
    }
    let mut value = entry.value.as_ref().ok_or(Error::NotReady)?;
    for token in pointer[entry.pointer.len()..]
        .strip_prefix('/')
        .into_iter()
        .flat_map(|rest| rest.split('/'))
    {
        let CborValue::Map(fields) = value else {
            return Err(Error::NotReady);
        };
        value = fields
            .iter()
            .find_map(|(k, v)| (k.as_text() == Some(token)).then_some(v))
            .ok_or(Error::NotReady)?;
    }
    Ok(value)
}

fn lookup_opt_i64(capture: &CapturedSelection, pointer: &str) -> Result<Option<i64>, Error> {
    let value = lookup_pointer(capture, pointer)?;
    let CborValue::Map(fields) = value else {
        return Err(Error::NotReady);
    };
    let Some(num) = fields
        .iter()
        .find_map(|(k, v)| (k.as_text() == Some("number")).then_some(v))
    else {
        return Ok(None);
    };
    match num {
        CborValue::Null => Ok(None),
        CborValue::Integer(n) => i64::try_from(*n)
            .map(Some)
            .map_err(|_| Error::Source(format!("{pointer}: integer overflow"))),
        _ => Err(Error::Source(format!("{pointer}: expected integer"))),
    }
}

fn lookup_beatmap_field<'a>(capture: &'a CapturedSelection, field: &str) -> Option<&'a CborValue> {
    let CborValue::Map(fields) = lookup_pointer(capture, "/beatmap").ok()? else {
        return None;
    };
    fields
        .iter()
        .find_map(|(k, v)| (k.as_text() == Some(field)).then_some(v))
}
