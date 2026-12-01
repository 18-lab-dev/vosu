    fn release(tag: &str, flags: &str, assets: &str) -> Vec<u8> {
        format!(r#"{{"tag_name":"{tag}",{flags}"assets":[{assets}]}}"#).into_bytes()
    }
    fn asset(name: &str, digest: &str) -> String {
        format!(
            r#"{{"name":"{name}","browser_download_url":"https://example.com/a.zip","digest":"{digest}"}}"#
        )
    }
    const HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn validates_release_versions_assets_and_digest() {
        let current = Version::new(0, 1, 0);
        assert_eq!(
            parse_latest_release(&release("v0.1.0", "", ""), &current, "linux", false).unwrap(),
            ReleaseDecision::Latest(current.clone())
        );
        assert_eq!(
            parse_latest_release(&release("v0.0.9", "", ""), &current, "linux", false).unwrap(),
            ReleaseDecision::Latest(current.clone())
        );
        let good = asset("vosu-linux-v0.2.0.zip", &format!("sha256:{HASH}"));
        assert!(matches!(
            parse_latest_release(&release("v0.2.0", "", &good), &current, "linux", false).unwrap(),
            ReleaseDecision::Update(_)
        ));
        assert_eq!(
            parse_latest_release(&release("v0.2.0", "", ""), &current, "linux", false).unwrap(),
            ReleaseDecision::NoFiles
        );
        // The former tosu asset name is retained only as a cutover rejection fixture.
        let legacy = asset("tosu-linux-v0.2.0.zip", &format!("sha256:{HASH}"));
        assert_eq!(
            parse_latest_release(&release("v0.2.0", "", &legacy), &current, "linux", false)
                .unwrap(),
            ReleaseDecision::NoFiles
        );
        assert!(
            parse_latest_release(
                &release("v0.2.0", "", &format!("{good},{good}")),
                &current,
                "linux",
                false
            )
            .is_err()
        );
        assert!(
            parse_latest_release(
                &release("v0.2.0", "", &asset("vosu-linux-v0.2.0.zip", "sha256:no")),
                &current,
                "linux",
                false
            )
            .is_err()
        );
        assert_eq!(
            parse_latest_release(&release("v0.2.0-beta.1", "", ""), &current, "linux", false)
                .unwrap(),
            ReleaseDecision::Latest(current.clone())
        );
        assert_eq!(
            parse_latest_release(
                &release("v0.2.0", "\"prerelease\":true,", ""),
                &current,
                "linux",
                false
            )
            .unwrap(),
            ReleaseDecision::Latest(current.clone())
        );
        let forced = Version::parse("0.1.0-forced").unwrap();
        assert_eq!(
            parse_latest_release(&release("v0.2.0", "", &good), &forced, "linux", false).unwrap(),
            ReleaseDecision::SuppressedForced
        );
        assert!(parse_latest_release(br#"{"tag_name":7}"#, &current, "linux", false).is_err());
    }

    #[test]
    fn windows_installer_is_never_selected_for_self_update() {
        let current = Version::new(2, 0, 0);
        let installer = asset(
            "vosu-2.0.1-x86_64-pc-windows-msvc-setup.exe",
            &format!("sha256:{HASH}"),
        );
        assert_eq!(
            parse_latest_release(&release("v2.0.1", "", &installer), &current, "windows", false)
                .unwrap(),
            ReleaseDecision::NoFiles
        );
        let zip = "vosu-windows-v2.0.1.zip";
        let assets = format!("{installer},{}", asset(zip, &format!("sha256:{HASH}")));
        let decision =
            parse_latest_release(&release("v2.0.1", "", &assets), &current, "windows", false)
                .unwrap();
        assert!(matches!(decision, ReleaseDecision::Update(update) if update.asset_name == zip));
    }

    #[test]
    fn major_release_is_reported_not_validated_without_consent_and_installable_with_it() {
        let current = Version::new(1, 2, 3);
        let good = asset("vosu-linux-v2.0.0.zip", &format!("sha256:{HASH}"));
        // No asset at all: a report-only decision still succeeds without
        // consulting the asset list.
        let no_asset = release_with_html_url(
            "v2.0.0",
            "",
            "",
            "https://github.com/18-lab-dev/vosu/releases/tag/v2.0.0",
        );
        assert_eq!(
            parse_latest_release(&no_asset, &current, "linux", false).unwrap(),
            ReleaseDecision::MajorAvailable(MajorRelease {
                version: Version::new(2, 0, 0),
                release_url: "https://github.com/18-lab-dev/vosu/releases/tag/v2.0.0".into(),
            })
        );
        let with_asset = release_with_html_url(
            "v2.0.0",
            "",
            &good,
            "https://github.com/18-lab-dev/vosu/releases/tag/v2.0.0",
        );
        assert_eq!(
            parse_latest_release(&with_asset, &current, "linux", false).unwrap(),
            ReleaseDecision::MajorAvailable(MajorRelease {
                version: Version::new(2, 0, 0),
                release_url: "https://github.com/18-lab-dev/vosu/releases/tag/v2.0.0".into(),
            }),
            "major release is never validated against its asset without consent"
        );
        assert!(matches!(
            parse_latest_release(&with_asset, &current, "linux", true).unwrap(),
            ReleaseDecision::Update(_)
        ));
        // A same-major release is unaffected by the consent flag.
        let minor = release("v1.3.0", "", &asset("vosu-linux-v1.3.0.zip", &format!("sha256:{HASH}")));
        assert!(matches!(
            parse_latest_release(&minor, &current, "linux", false).unwrap(),
            ReleaseDecision::Update(_)
        ));
    }

    fn release_with_html_url(tag: &str, flags: &str, assets: &str, html_url: &str) -> Vec<u8> {
        format!(
            r#"{{"tag_name":"{tag}",{flags}"html_url":"{html_url}","assets":[{assets}]}}"#
        )
        .into_bytes()
    }

    #[test]
    fn forced_and_development_startup_policies_short_circuit_release_lookup() {
        assert!(is_forced_version(&Version::parse("0.1.0-forced").unwrap()));
        assert!(!is_forced_version(&Version::new(0, 1, 0)));
        if cfg!(debug_assertions) {
            assert!(!startup_uses_remote_release());
        }
    }

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    fn os_arguments(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_exact_internal_startup_roles_and_ignores_public_arguments() {
        assert_eq!(
            parse_startup_update_args(os_arguments(&["--update=true", "--unknown=yes"])).unwrap(),
            StartupIntent::Ordinary
        );
        assert_eq!(
            parse_startup_update_args(os_arguments(&[
                "--update-helper",
                &format!("--update-token={TOKEN}"),
                "--update-record=/tmp/record",
            ]))
            .unwrap(),
            StartupIntent::Helper {
                record_path: PathBuf::from("/tmp/record"),
                transaction_token: TOKEN.into(),
            }
        );
        let candidate = parse_startup_update_args(os_arguments(&[
            "--update-candidate",
            "--update-ready=127.0.0.1:24050",
            &format!("--update-token={TOKEN}"),
            "--update-record=/tmp/record",
        ]))
        .unwrap();
        assert!(matches!(
            candidate,
            StartupIntent::Candidate(StartupReadiness {
                transaction_token,
                address,
                ..
            }) if transaction_token == TOKEN
                && address == "127.0.0.1:24050".parse::<SocketAddr>().unwrap()
        ));
        assert!(matches!(
            parse_startup_update_args(os_arguments(&[
                "--update-rollback",
                "--update-ready=[::1]:24050",
                &format!("--update-token={TOKEN}"),
                "--update-record=/tmp/record",
            ]))
            .unwrap(),
            StartupIntent::Rollback(_)
        ));
    }

    #[test]
    fn rejects_partial_conflicting_duplicate_and_malformed_internal_roles() {
        let cases = [
            vec!["--update-helper".to_owned()],
            vec![
                "--update-helper".to_owned(),
                "--update-candidate".to_owned(),
                "--update-ready=127.0.0.1:1".to_owned(),
                format!("--update-token={TOKEN}"),
                "--update-record=/tmp/r".to_owned(),
            ],
            vec![
                "--update-candidate".to_owned(),
                "--update-rollback".to_owned(),
                "--update-ready=127.0.0.1:1".to_owned(),
                format!("--update-token={TOKEN}"),
                "--update-record=/tmp/r".to_owned(),
            ],
            vec![
                "--update-helper".to_owned(),
                format!("--update-token={TOKEN}"),
                format!("--update-token={TOKEN}"),
                "--update-record=/tmp/r".to_owned(),
            ],
            vec!["--update-ready".to_owned()],
            vec![
                "--update-candidate=short".to_owned(),
                "--update-ready=127.0.0.1:1".to_owned(),
                format!("--update-token={TOKEN}"),
                "--update-record=/tmp/r".to_owned(),
            ],
        ];
        for arguments in cases {
            assert!(
                matches!(
                    parse_startup_update_args(
                        arguments.iter().map(|value| OsString::from(value.as_str()))
                    ),
                    Err(UpdateError::InternalArguments(_))
                ),
                "{arguments:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn preserves_non_utf8_internal_record_path() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let mut record_argument = b"--update-record=/tmp/".to_vec();
        record_argument.push(0xff);
        let intent = parse_startup_update_args([
            OsString::from("--update-helper"),
            OsString::from(format!("--update-token={TOKEN}")),
            OsString::from_vec(record_argument),
        ])
        .unwrap();
        let StartupIntent::Helper { record_path, .. } = intent else {
            panic!("expected helper intent");
        };
        assert_eq!(record_path.as_os_str().as_bytes(), b"/tmp/\xff");
    }

    #[cfg(unix)]
    #[test]
    fn canonicalizes_two_update_generations_without_losing_non_utf8_user_args() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};

        let user_value = OsString::from_vec(vec![b'u', b's', b'e', b'r', 0xff]);
        let first = canonical_original_args([
            OsString::from("--update-candidate"),
            OsString::from("--user-option"),
            user_value.clone(),
            OsString::from("--update-ready=127.0.0.1:1"),
            OsString::from(format!("--update-token={TOKEN}")),
            OsString::from("--update-record=/tmp/first"),
        ]);
        let mut replay = first
            .iter()
            .map(EncodedOsString::restore)
            .collect::<io::Result<Vec<_>>>()
            .unwrap();
        replay.extend([
            OsString::from("--update-rollback"),
            OsString::from("--update-ready"),
            OsString::from("127.0.0.1:2"),
            OsString::from("--update-token"),
            OsString::from(TOKEN),
            OsString::from("--update-record"),
            OsString::from_vec(b"/tmp/second-\xff".to_vec()),
        ]);
        let second = canonical_original_args(replay);
        let restored = second
            .iter()
            .map(EncodedOsString::restore)
            .collect::<io::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[0], OsString::from("--user-option"));
        assert_eq!(
            restored[1].as_os_str().as_bytes(),
            user_value.as_os_str().as_bytes()
        );
    }

    #[tokio::test]
    async fn check_release_skips_transaction_when_no_update_will_be_prepared() {
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use vosu_net::streaming::{
            AddressResolver, Deadlines, DownloadLimits, ResolverFuture, TestNetworkConfig,
        };

        struct Loopback(std::net::IpAddr);
        impl AddressResolver for Loopback {
            fn resolve<'a>(&'a self, _: &'a str) -> ResolverFuture<'a> {
                let address = self.0;
                Box::pin(async move { Ok(vec![address]) })
            }
        }

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let latest_body = r#"{"tag_name":"v1.2.6","assets":[]}"#.to_owned();
        let update_body = format!(
            r#"{{"tag_name":"v2.1.0","assets":[{{"name":"vosu-linux-v2.1.0.zip","browser_download_url":"http://release.invalid:{}/a.zip","digest":"sha256:{HASH}"}}]}}"#,
            addr.port()
        );
        let server = tokio::spawn(async move {
            for body in [latest_body, update_body] {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });

        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("vosu");
        fs::write(&target, b"binary").unwrap();
        let platform = FakePlatform::new();
        // If TransactionGuard::begin were called before confirming an update to
        // prepare, BeforeRecordCreate would fail immediately.
        platform
            .fail_cut
            .store(cut_code(UpdateCut::BeforeRecordCreate), Ordering::SeqCst);
        let config = TestNetworkConfig::new(
            Arc::new(Loopback(addr.ip())),
            vec!["release.invalid".to_owned()],
            vec![addr],
        )
        .unwrap();
        let client = StreamingClient::for_test_network(
            config,
            Deadlines::default(),
            DownloadLimits::default(),
        );
        let url = format!("http://release.invalid:{}/releases/latest", addr.port());
        let cancel = CancellationToken::new();
        let current = Version::parse("2.0.0-alpha.2").unwrap();

        let decision = vosu_proptest::bounded!(check_release_and_prepare(ReleaseCheckRequest {
            prepare_available: true,
            major_consent: false,
            program_dir: temp.path(),
            target: &target,
            current: &current,
            platform_name: "linux",
            release_api: &url,
            platform: &platform,
            client: &client,
            cancel: &cancel,
        }))
        .unwrap();
        assert!(matches!(&decision, UpdateCheck::Latest(v) if v == &current));
        assert!(!temp.path().join(INSTALL_RECORD_NAME).exists());

        let available = vosu_proptest::bounded!(check_release_and_prepare(ReleaseCheckRequest {
            prepare_available: false,
            major_consent: false,
            program_dir: temp.path(),
            target: &target,
            current: &current,
            platform_name: "linux",
            release_api: &url,
            platform: &platform,
            client: &client,
            cancel: &cancel,
        }))
        .unwrap();
        assert!(matches!(&available, UpdateCheck::Available(v) if v == &Version::new(2, 1, 0)));
        assert!(!temp.path().join(INSTALL_RECORD_NAME).exists());

        server.abort();
    }

    #[tokio::test]
    async fn check_release_rejects_oversized_metadata_at_streaming_limit() {
        use std::sync::Arc;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use vosu_net::streaming::{
            AddressResolver, Deadlines, DownloadLimits, ResolverFuture, TestNetworkConfig,
        };

        struct Loopback(std::net::IpAddr);
        impl AddressResolver for Loopback {
            fn resolve<'a>(&'a self, _: &'a str) -> ResolverFuture<'a> {
                let address = self.0;
                Box::pin(async move { Ok(vec![address]) })
            }
        }

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let oversized = vec![b' '; 1024 * 1024 + 64];
        let server = tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).await;
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                oversized.len()
            );
            let _ = stream.write_all(header.as_bytes()).await;
            let _ = stream.write_all(&oversized).await;
            let _ = stream.shutdown().await;
        });

        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("vosu");
        fs::write(&target, b"binary").unwrap();
        let platform = FakePlatform::new();
        platform
            .fail_cut
            .store(cut_code(UpdateCut::BeforeRecordCreate), Ordering::SeqCst);
        let config = TestNetworkConfig::new(
            Arc::new(Loopback(addr.ip())),
            vec!["release.invalid".to_owned()],
            vec![addr],
        )
        .unwrap();
        // Caller passes the default 1 GiB client; release metadata check must
        // enforce its own 1 MiB streaming cap before buffering.
        let client = StreamingClient::for_test_network(
            config,
            Deadlines::default(),
            DownloadLimits::default(),
        );
        let url = format!("http://release.invalid:{}/releases/latest", addr.port());
        let cancel = CancellationToken::new();
        let current = Version::parse("2.0.0-alpha.2").unwrap();

        let err = vosu_proptest::bounded!(check_release_and_prepare(ReleaseCheckRequest {
            prepare_available: true,
            major_consent: false,
            program_dir: temp.path(),
            target: &target,
            current: &current,
            platform_name: "linux",
            release_api: &url,
            platform: &platform,
            client: &client,
            cancel: &cancel,
        }))
        .err()
        .expect("oversized metadata must be rejected");
        assert!(
            matches!(&err, UpdateError::Metadata(msg) if msg.contains("1 MiB")),
            "unexpected error: {err:?}"
        );
        assert!(!temp.path().join(INSTALL_RECORD_NAME).exists());

        server.abort();
    }

    #[test]
    fn prerelease_builds_discover_newer_prereleases_and_stable_while_stable_rejects_prereleases() {
        let alpha2 = Version::parse("2.0.0-alpha.2").unwrap();
        let stable = Version::new(1, 2, 6);
        assert_eq!(default_release_api(&alpha2), RELEASES_LIST_API);
        assert_eq!(default_release_api(&stable), LATEST_RELEASE_API);
        assert_eq!(default_release_api(&Version::new(2, 0, 0)), LATEST_RELEASE_API);

        let a3_asset = asset("vosu-linux-v2.0.0-alpha.3.zip", &format!("sha256:{HASH}"));
        let stable_asset = asset("vosu-linux-v2.0.0.zip", &format!("sha256:{HASH}"));

        // Prerelease 2.0.0-alpha.2 finds 2.0.0-alpha.3 (ignoring drafts and non-semver tags).
        let list_with_alpha3 = format!(
            r#"[
                {{"tag_name":"v2.0.0-alpha.9","draft":true,"prerelease":true,"assets":[]}},
                {{"tag_name":"nightly-latest","draft":false,"prerelease":true,"assets":[]}},
                {{"tag_name":"v2.0.0-alpha.1","draft":false,"prerelease":true,"assets":[]}},
                {{"tag_name":"v2.0.0-alpha.3","draft":false,"prerelease":true,"assets":[{a3_asset}]}}
            ]"#
        );
        match parse_release_list(list_with_alpha3.as_bytes(), &alpha2, "linux", false).unwrap() {
            ReleaseDecision::Update(validated) => {
                assert_eq!(validated.version, Version::parse("2.0.0-alpha.3").unwrap());
                assert_eq!(validated.asset_name, "vosu-linux-v2.0.0-alpha.3.zip");
            }
            other => panic!("expected prerelease Update, got {other:?}"),
        }

        // Prerelease 2.0.0-alpha.2 also graduates to stable 2.0.0 (higher than 2.0.0-alpha.3).
        let list_with_stable = format!(
            r#"[
                {{"tag_name":"v2.0.0-alpha.3","draft":false,"prerelease":true,"assets":[{a3_asset}]}},
                {{"tag_name":"v2.0.0","draft":false,"prerelease":false,"assets":[{stable_asset}]}}
            ]"#
        );
        match parse_release_list(list_with_stable.as_bytes(), &alpha2, "linux", false).unwrap() {
            ReleaseDecision::Update(validated) => {
                assert_eq!(validated.version, Version::new(2, 0, 0));
            }
            other => panic!("expected stable graduation Update, got {other:?}"),
        }

        // Stable 1.2.6 strictly rejects 2.0.0-alpha.3 in both single-release and list parsers.
        assert_eq!(
            parse_latest_release(
                &release("v2.0.0-alpha.3", "\"prerelease\":true,", &a3_asset),
                &stable,
                "linux",
                true
            )
            .unwrap(),
            ReleaseDecision::Latest(stable.clone())
        );
        assert_eq!(
            parse_release_list(list_with_alpha3.as_bytes(), &stable, "linux", true).unwrap(),
            ReleaseDecision::Latest(stable.clone())
        );

        // Next major prerelease requires consent just like stable major jumps.
        let list_major = r#"[
            {"tag_name":"v3.0.0-alpha.1","draft":false,"prerelease":true,"html_url":"https://example.com/v3","assets":[]}
        ]"#;
        assert_eq!(
            parse_release_list(list_major.as_bytes(), &alpha2, "linux", false).unwrap(),
            ReleaseDecision::MajorAvailable(MajorRelease {
                version: Version::parse("3.0.0-alpha.1").unwrap(),
                release_url: "https://example.com/v3".into(),
            })
        );
    }

    #[test]
    fn clear_quarantine_removes_only_quarantine_entries() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_quarantined_entries(dir.path()));
        let q1 = dir.path().join(".vosu-update.quarantine-12345");
        let q2 = dir.path().join(".vosu-update.quarantine");
        let keep = dir.path().join("vosu.toml");
        fs::write(&q1, b"quarantined").unwrap();
        fs::write(&q2, b"quarantined2").unwrap();
        fs::write(&keep, b"keep").unwrap();
        assert!(has_quarantined_entries(dir.path()));
        assert_eq!(clear_quarantine(dir.path()).unwrap(), 2);
        assert!(!has_quarantined_entries(dir.path()));
        assert!(!q1.exists());
        assert!(!q2.exists());
        assert!(keep.exists());
        assert_eq!(clear_quarantine(dir.path()).unwrap(), 0);
    }
