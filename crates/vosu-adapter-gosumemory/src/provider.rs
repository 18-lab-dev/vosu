//! Unmounted gosuMemory projection and selector-derived sampling demand.
use bytes::Bytes;
use std::sync::{Arc, OnceLock};
use vosu_adapter_support::filtered::{project_to_bytes, selects_path};
use vosu_plugin_api::Selector;
use vosu_surface::filter::Filter;
use vosu_surface::{
    projection::{Projection, ProjectionError, ProjectionView},
    state::CapturedSelection,
};

pub struct Provider;
impl Projection<Filter, Bytes> for Provider {
    fn observes_field(&self, entry: &vosu_plugin_api::StateEntry, field: &str) -> bool {
        entry.ns != "vosu.osu"
            || entry.pointer != "/tourney"
            || !matches!(field, "keysOverlay" | "preciseUnstableRate")
    }
    fn selectors(&self) -> Vec<Selector> {
        crate::view::selectors()
    }
    fn demand_selectors(&self, filters: &[Filter]) -> Vec<Selector> {
        self.selectors()
            .into_iter()
            .filter(|selector| match selector.pointer.as_str() {
                "/keys/overlay" => selects_path(filters, &["gameplay", "keyOverlay"]),
                "/play/hitErrors/all" => {
                    selects_path(filters, &["gameplay", "hits", "hitErrorArray"])
                }
                "/tourney" | "/tourneyAvailability" => selects_path(filters, &["tourney"]),
                _ => true,
            })
            .collect()
    }
    fn decode(
        &self,
        capture: CapturedSelection,
    ) -> Result<Arc<dyn ProjectionView<Filter, Bytes>>, ProjectionError> {
        let encoded = match crate::encode_capture(&capture) {
            Ok(bytes) => Ok(bytes),
            Err(_) => {
                // Only selection errors are projection failures. Encoding a
                // decoded selection can also fail (e.g. ready tourney with
                // null data); that must remain an error of the snapshot.
                let view =
                    crate::view::View::decode(capture.clone()).map_err(|error| match error {
                        crate::Error::NotReady => ProjectionError::NotReady,
                        other => ProjectionError::Failed(other.to_string()),
                    })?;
                crate::encode(&view).map_err(|e| e.to_string())
            }
        };
        Ok(Arc::new(Snapshot {
            capture,
            encoded,
            response: OnceLock::new(),
        }))
    }
}
struct Snapshot {
    capture: CapturedSelection,
    encoded: Result<Bytes, String>,
    response: OnceLock<Result<crate::model::Response, String>>,
}
impl ProjectionView<Filter, Bytes> for Snapshot {
    fn encode(&self, filters: &[Filter]) -> Result<Bytes, String> {
        if filters.is_empty() {
            self.encoded.clone()
        } else {
            // Cold DTO assembly happens once for this immutable generation,
            // never once per filtered client or distinct filter plan.
            let response = self.response.get_or_init(|| {
                let view =
                    crate::view::View::decode(self.capture.clone()).map_err(|e| e.to_string())?;
                crate::build(&view).map_err(|e| e.to_string())
            });
            Ok(project_to_bytes(
                response.as_ref().map_err(Clone::clone)?,
                filters,
            ))
        }
    }
}
