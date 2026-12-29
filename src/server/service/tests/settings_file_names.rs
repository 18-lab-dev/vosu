/// Another name the filesystem has for `path`, if it made one.
#[cfg(windows)]
fn short_name(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let wide = path.as_os_str().encode_wide().chain(Some(0)).collect::<Vec<_>>();
    let mut short = [0_u16; 1024];
    // SAFETY: `wide` ends with NUL, and the length is that of `short`.
    let length = unsafe { GetShortPathNameW(wide.as_ptr(), short.as_mut_ptr(), short.len() as u32) };
    let short = String::from_utf16(&short[..length as usize]).ok()?;
    let name = short.rsplit('\\').next()?.to_owned();
    (!name.is_empty() && !name.eq_ignore_ascii_case(path.file_name()?.to_str()?)).then_some(name)
}

/// Windows opens one file under many names. Whatever a request calls it, a
/// settings file is withheld from an untrusted request, and nobody can load it
/// as a script.
#[tokio::test]
async fn settings_files_stay_protected_under_every_name_the_filesystem_accepts() {
    let root = tempfile::tempdir().unwrap();
    let folder = root.path().join("static/vault");
    std::fs::create_dir_all(&folder).unwrap();
    let delegate = skin_index_delegate(root.path(), BeatmapFiles {
        static_root: Some(root.path().join("static")), ..Default::default()
    });
    for file in crate::counters::SETTINGS_FILES {
        std::fs::write(folder.join(file), "apiKey = \"SECRET\"\n").unwrap();
        let mut names = [
            "", "::$DATA", ":x", ":$DATA", "::$data", "%3A%3A$DATA", ".", "%20", "%20.", "..", "/", "/.", "%2f", "%2f.",
            "%5c", "%5c.",
        ]
        .map(|suffix| format!("{file}{suffix}"))
        .to_vec();
        names.extend([file.to_uppercase(), format!("%2e/{file}"), format!(".%5c{file}"), format!("%2f{file}")]);
        #[cfg(windows)]
        names.extend(short_name(&folder.join(file)));
        for name in names {
            for trusted in [false, true] {
                let mut request = Request::builder().uri(format!("/vault/{name}")).body(Body::empty()).unwrap();
                if trusted {
                    request.extensions_mut().insert(Untrusted::no());
                }
                let response = delegate.file(Endpoint::CounterStatic, request).await;
                let nosniff = response.headers().get(header::X_CONTENT_TYPE_OPTIONS).is_some_and(|value| value == "nosniff");
                let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
                let served = body.windows(6).any(|part| part == b"SECRET");
                assert!(!served || trusted, "untrusted: {name}");
                // Only TOML is also a script.
                assert!(!served || nosniff || file.ends_with(".json"), "script: {name}");
                assert!(served || !trusted || name != file, "{name} is not served at all");
            }
        }
    }
}
