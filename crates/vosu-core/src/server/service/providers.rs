/// Config facade for `/api/settingsSave` and `GET /api/settings`.
pub trait ConfigUpdateService: Send + Sync {
    fn save(&self, values: Value) -> ProviderFuture<'_, Result<(), String>>;
    /// `SettingsView` (A7.1): the Settings page's values, never
    /// `ENABLE_DASHBOARD`, a secret or a credential.
    fn view(&self) -> Value;
}

/// Runtime report input facade; report rendering remains in `report.rs`.
pub trait ReportInputProvider: Send + Sync {
    fn capture(&self) -> Result<ReportInput, String>;
    /// Read-only dashboard metadata; no machine probing or log collection.
    fn dashboard_status(&self) -> Value {
        json!({ "instances": [], "available": false })
    }
    /// Dismisses the 1.x -> 2.0 migration summary banner durably.
    fn dismiss_migration(&self) -> ProviderFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

/// `POST /api/setup/capabilities`'s answer (Linux, ADR 0028). `restart`, when
/// present, begins the in-place restart once the answer is delivered.
pub struct CapabilityGrant {
    pub body: Value,
    pub restart: Option<DeferredUpdateTrigger>,
}

/// The dashboard's **Grant permission** action: `vosu --setup`'s transaction
/// behind the operating system's authentication prompt, applied to the
/// running daemon. Routing has already enforced the dashboard listener,
/// its origin and `X-Vosu-CSRF`.
pub trait CapabilitySetupRoute: Send + Sync {
    fn grant(&self) -> ProviderFuture<'_, CapabilityGrant>;
}

pub struct DeferredUpdateTrigger(Option<Box<dyn FnOnce() + Send + 'static>>);

impl DeferredUpdateTrigger {
    pub fn new(trigger: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(trigger)))
    }

    pub(crate) fn fire(mut self) {
        if let Some(trigger) = self.0.take() {
            trigger();
        }
    }
}

pub enum UpdateRouteResult {
    Latest,
    NoFiles,
    Updated(DeferredUpdateTrigger),
    /// A newer stable release exists whose major version is greater than the
    /// running build's; the caller did not supply consent, so nothing was
    /// installed.
    MajorAvailable { version: String, release_url: String },
}

/// Non-mutating on-demand check outcome for `POST /api/updater/check`.
pub enum UpdateCheckRouteResult {
    ManagedExternally,
    Latest,
    NoFiles,
    Available { version: String },
    MajorAvailable { version: String, release_url: String },
}

/// Single-flight update operation. Implementations prepare and spawn the helper
/// but defer daemon shutdown through `DeferredUpdateTrigger` until the terminal
/// response body has been consumed (or dropped on disconnect).
pub trait UpdaterHandoff: Send + Sync {
    /// `major_consent` must be `true` for the caller to accept installing a
    /// release whose major version exceeds the running build's; otherwise
    /// such a release is reported as `UpdateRouteResult::MajorAvailable`
    /// instead of being installed.
    fn run_update(
        &self,
        major_consent: bool,
    ) -> ProviderFuture<'_, Result<UpdateRouteResult, String>>;

    /// Non-mutating on-demand check against GitHub (or the test endpoint).
    fn check_update(&self) -> ProviderFuture<'_, Result<UpdateCheckRouteResult, String>> {
        Box::pin(async { Ok(UpdateCheckRouteResult::Latest) })
    }

    /// Removes quarantined update records in the program directory and clears
    /// the startup quarantine warning.
    fn clear_quarantine(&self) -> ProviderFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }
}

