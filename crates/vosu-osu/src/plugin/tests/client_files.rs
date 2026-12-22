//! The files that make a test folder look like an installed client.

use std::path::Path;

/// Puts one client file into a test's own `folder`.
#[expect(
    clippy::disallowed_methods,
    reason = "a disposable file in the test's own temporary directory"
)]
pub(super) fn install(folder: &Path, file: &str, contents: &str) {
    std::fs::write(folder.join(file), contents).unwrap();
}

/// Puts what an osu!lazer build of `version` ships into `folder`.
pub(super) fn install_lazer(folder: &Path, version: &str) {
    install(
        folder,
        "osu!.deps.json",
        &format!(r#"{{"libraries":{{"osu!/{version}-lazer":{{}}}}}}"#),
    );
}
