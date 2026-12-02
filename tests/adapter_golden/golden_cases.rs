//! The pinned golden run, and comparator self-tests over the committed
//! synthetic mechanics fixture.
//!
//! `golden_fixtures_replay_at_the_cargo_pin` is the M4b evidence test. It
//! reads only `tests/fixtures/upstream/<Cargo pin>/`, replays every case and
//! fails on any finding outside the exact reviewed pending-recapture list,
//! a stale entry, or an unused divergence rule. Before the pilot fixture was
//! committed, the exact Cargo pin could be marked `PENDING_PILOT`, with no replay.
//! Every other test here runs the same comparator over
//! `tests/fixtures/golden-synthetic/`: vosu-generated mechanics input that is
//! never pilot or full evidence.
use super::{
    Value,
    compare::{self, Mismatch, Observed},
    divergence::{self, LedgerRow, Rule},
    fixture::{self, Body, Case, Fixture, Pinned, Platform, Provenance, repo_root},
    json,
    replay::Replay,
    routes, synthetic,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::LazyLock,
    time::Duration,
};

pub const SYNTHETIC_DIR: &str = "tests/fixtures/golden-synthetic";

pub fn pin() -> String {
    fixture::pin(&repo_root()).unwrap_or_else(|e| panic!("{e}"))
}
pub fn synthetic_dir() -> PathBuf {
    repo_root().join(SYNTHETIC_DIR)
}

pub static SYNTHETIC: LazyLock<Fixture> = LazyLock::new(|| {
    fixture::load(&synthetic_dir(), &pin(), Provenance::Synthetic)
        .unwrap_or_else(|e| panic!("synthetic fixture: {e}"))
});
/// One replay of this host's primary synthetic platform, shared by the
/// comparator tests.
static OBSERVED: LazyLock<Vec<Result<Observed, String>>> =
    LazyLock::new(|| compare::observe(platform()).unwrap_or_else(|e| panic!("{e}")));

/// The synthetic platforms this host replays: route bytes depend on the
/// replaying OS, so only platforms named for it are compared here.
fn host_platforms() -> Vec<&'static Platform> {
    let prefix = format!("{}-", synthetic::host_os());
    let platforms: Vec<_> = SYNTHETIC
        .platforms
        .iter()
        .filter(|platform| platform.name.starts_with(&prefix))
        .collect();
    assert!(
        !platforms.is_empty(),
        "no synthetic platform replays on {}: this OS would have zero comparator coverage",
        synthetic::host_os()
    );
    platforms
}
fn platform() -> &'static Platform {
    host_platforms()[0]
}
fn ledger() -> BTreeMap<String, LedgerRow> {
    let path = repo_root().join("tests/fixtures/upstream/DIVERGENCES.md");
    divergence::ledger(&std::fs::read_to_string(path).unwrap()).unwrap()
}
fn case_mut<'a>(platform: &'a mut Platform, id: &str) -> &'a mut Case {
    platform
        .cases
        .iter_mut()
        .find(|case| case.id == id)
        .unwrap_or_else(|| panic!("no synthetic case {id}"))
}
fn set_header(case: &mut Case, name: &str, value: &str) {
    let header = case
        .expected
        .headers
        .iter_mut()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("{}: no {name}", case.id));
    header.1 = value.to_owned();
}
fn text_mut(case: &mut Case) -> &mut String {
    let Body::Text(text) = &mut case.expected.body else {
        panic!("{}: binary body", case.id)
    };
    text
}
fn set_text(case: &mut Case, text: String) {
    if let Some((_, length)) = case
        .expected
        .headers
        .iter_mut()
        .find(|(name, _)| name == "content-length")
    {
        *length = text.len().to_string();
    }
    *text_mut(case) = text;
}
/// The (case, part) pairs the comparator reports.
fn mismatches(platform: &Platform, rules: &[Rule]) -> Vec<(String, String)> {
    compare::compare(platform, &OBSERVED, rules)
        .mismatches
        .into_iter()
        .map(|Mismatch { case, part, .. }| (case, part))
        .collect()
}
fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(c, p)| ((*c).to_owned(), (*p).to_owned()))
        .collect()
}
fn with(platform: Platform) -> Fixture {
    Fixture {
        platforms: vec![platform],
        ..SYNTHETIC.clone()
    }
}
fn rules(fixture: &Fixture, list: Vec<Value>) -> Result<Vec<Rule>, String> {
    divergence::rules(
        Some(&json!({"format": divergence::FORMAT, "rules": list})),
        &ledger(),
        fixture,
    )
}

#[test]
fn golden_fixtures_replay_at_the_cargo_pin() {
    let repo = repo_root();
    let pin = pin();
    match fixture::discover(&repo.join("tests/fixtures/upstream"), &pin) {
        Err(error) => panic!("{error}"),
        Ok(Pinned::Pending { reason }) => eprintln!(
            "\n=== adapter_golden: NO GOLDEN COVERAGE for pin {pin} ===\n{reason}\nZero \
             upstream cases were compared. This run is not pilot or full evidence.\n"
        ),
        Ok(Pinned::Present(fixture)) => {
            let rules = divergence::rules(fixture.rules.as_ref(), &ledger(), &fixture)
                .unwrap_or_else(|e| panic!("{e}"));
            super::pending::run(&fixture, &rules)
                .unwrap_or_else(|e| panic!("golden mismatches at pin {pin}:\n{e}"));
        }
    }
}

#[test]
fn if_range_golden_checks_the_same_full_asset() {
    let Pinned::Present(fixture) =
        fixture::discover(&repo_root().join("tests/fixtures/upstream"), &pin()).unwrap()
    else {
        return;
    };
    let rules = divergence::rules(fixture.rules.as_ref(), &ledger(), &fixture).unwrap();
    let mut platform = fixture
        .platforms
        .into_iter()
        .find(|platform| platform.name == "windows-lazer")
        .unwrap();
    platform.cases.retain(|case| {
        matches!(
            case.id.as_str(),
            "files.conditional.if-range-other" | "files.conditional.if-range-past"
        )
    });
    assert_eq!(platform.cases.len(), 2);
    let mut observed = compare::observe(&platform).unwrap();
    let report = compare::compare(&platform, &observed, &rules);
    assert!(report.mismatches.is_empty(), "{:#?}", report.mismatches);

    let changed = observed[0].as_mut().unwrap();
    *changed.body.last_mut().unwrap() ^= 1;
    let report = compare::compare(&platform, &observed, &rules);
    assert_eq!(
        report
            .mismatches
            .into_iter()
            .map(|Mismatch { case, part, .. }| (case, part))
            .collect::<Vec<_>>(),
        pairs(&[(&platform.cases[0].id, "body")])
    );
}

#[test]
fn precise_filter_goldens_replay_in_command_order() {
    let fixture = fixture::discover(&repo_root().join("tests/fixtures/upstream"), &pin()).unwrap();
    let Pinned::Present(fixture) = fixture else {
        return;
    };
    let mut platform = fixture
        .platforms
        .into_iter()
        .find(|platform| platform.name == "windows-lazer")
        .expect("the pinned precise filter evidence is Windows-lazer");
    platform
        .cases
        .retain(|case| case.id.starts_with("ws.v2-precise.filter."));
    assert_eq!(platform.cases.len(), 5);
    let observed = compare::observe(&platform).unwrap();
    let report = compare::compare(&platform, &observed, &[]);
    assert!(report.mismatches.is_empty(), "{:#?}", report.mismatches);
}

#[test]
fn golden_excludes_only_the_terminal_client_initiated_normal_close() {
    let mut candidate = platform().clone();
    let mut close = super::fixture::ExpectedFrame {
        from_server: false,
        fin: true,
        opcode: 8,
        masked: true,
        length: 2,
        payload: 1000_u16.to_be_bytes().to_vec(),
    };
    let id = "ws.upgrade-websocket-v2";
    let frames = case_mut(&mut candidate, id)
        .expected
        .frames
        .as_mut()
        .unwrap();
    frames.push(close.clone());
    close.from_server = true;
    close.masked = false;
    frames.push(close);
    assert!(mismatches(&candidate, &[]).is_empty());

    let frames = case_mut(&mut candidate, id)
        .expected
        .frames
        .as_mut()
        .unwrap();
    frames.last_mut().unwrap().payload = 1001_u16.to_be_bytes().to_vec();
    assert_eq!(mismatches(&candidate, &[]), pairs(&[(id, "ws.frame")]));
}

#[test]
fn golden_synthetic_fixture_compares_with_nonzero_coverage() {
    assert_eq!(SYNTHETIC.provenance, Provenance::Synthetic);
    for platform in host_platforms() {
        let counts = platform.counts();
        assert!(counts.values().all(|count| *count > 0), "{counts:?}");
        let observed = if platform.name == self::platform().name {
            OBSERVED.clone()
        } else {
            compare::observe(platform).unwrap_or_else(|e| panic!("{e}"))
        };
        let report = compare::compare(platform, &observed, &[]);
        assert_eq!(report.mismatches, Vec::<Mismatch>::new());
        assert!(report.used.is_empty());
        let normalized = |rule: &str| {
            platform
                .cases
                .iter()
                .filter(|case| case.normalized.iter().any(|r| r == rule))
                .count()
        };
        // Every §7 header rule the synthetic set can exercise is exercised.
        assert!(platform.cases.iter().all(|case| {
            case.expected
                .headers
                .iter()
                .all(|(name, _)| fixture::compared(name) || name == "content-length")
        }));
        assert_eq!(normalized("header-etag"), 1);
        assert_eq!(normalized("header-last-modified"), 1);
        let conditional: BTreeSet<_> = platform
            .cases
            .iter()
            .filter_map(|case| case.conditional.as_deref())
            .collect();
        assert_eq!(conditional, BTreeSet::from(["etag", "last-modified"]));
        let frames: usize = platform
            .cases
            .iter()
            .filter_map(|case| case.expected.frames.as_ref())
            .map(Vec::len)
            .sum();
        assert!(frames > 0);
        eprintln!(
            "adapter_golden synthetic mechanics fixture (not evidence) {}: {} cases {counts:?}",
            platform.name,
            platform.cases.len()
        );
    }
}

/// Every synthetic platform, whichever OS replays it, records the
/// foreground facts of its own host: `true`/`false` from a Windows host and
/// `null` from the lazer-shaped Linux host. Both hold the same case IDs, so
/// each OS's comparator tests see the same cases.
#[test]
fn golden_synthetic_platforms_record_their_host_foreground_facts() {
    let mut ids = Vec::new();
    for platform in &SYNTHETIC.platforms {
        let mut sessions = 0;
        for case in &platform.cases {
            for session in case.replay.roster.iter().chain(&case.replay.session) {
                if platform.name == "linux-lazer" {
                    assert_eq!(
                        (session.variant.as_str(), session.foreground),
                        ("lazer", None)
                    );
                } else {
                    assert!(session.foreground.is_some(), "{}", platform.name);
                }
                sessions += 1;
            }
        }
        assert!(sessions > 0, "{}: no client case", platform.name);
        ids.push(
            platform
                .cases
                .iter()
                .map(|c| c.id.as_str())
                .collect::<Vec<_>>(),
        );
    }
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], ids[1]);
}

/// Two approved charts share one media type. Each recorded location selects
/// its own chart: the streamCompanion case of the second chart replays to
/// different, still exact, chart values.
#[test]
fn golden_two_assets_of_one_media_type_follow_their_recorded_location() {
    let platform = platform();
    let types: Vec<_> = platform
        .assets
        .iter()
        .map(|a| a.media_type.as_str())
        .collect();
    assert_eq!(types.len(), 2);
    assert_eq!(types[0], types[1]);
    let body = |id: &str| {
        let case = platform.cases.iter().find(|c| c.id == id).unwrap();
        let assets = compare::replay_assets(&platform.assets, &case.replay).unwrap();
        assert_eq!(assets.resources.len(), 1, "{id}");
        (assets.resources[0].path.clone(), case.expected.body.clone())
    };
    let (first, first_body) = body("state-http.get-json-sc");
    let (second, second_body) = body("state-http.get-json-sc-second-chart");
    let approved = |id: &str| platform.asset(id).unwrap().relative.clone();
    assert_eq!(first, approved("synthetic-chart"));
    assert_eq!(second, approved("synthetic-second-chart"));
    assert_ne!(first, second);
    assert_ne!(first_body, second_body);
    let report = compare::compare(platform, &OBSERVED, &[]);
    assert_eq!(report.mismatches, Vec::<Mismatch>::new());
}

#[test]
fn golden_explicit_calculation_copy_replays_in_both_safe_spellings() {
    let mut platform = platform().clone();
    let template = platform
        .cases
        .iter()
        .find(|case| case.id == "state-http.get-json-sc")
        .unwrap()
        .clone();
    let mut copy = platform.asset("synthetic-chart").unwrap().clone();
    copy.id = "calculate-probe-chart".into();
    copy.relative = "fixture set/probe.osu".into();
    platform.assets.push(copy);
    let (root, chart, sentinel) = if platform.name.starts_with("windows-") {
        (
            r"C:\vosu-golden\osu!\",
            r"client\files\fixture set\probe.osu",
            r"vosu-route-probe\sentinel.osu",
        )
    } else {
        (
            "/vosu-golden/osu!/",
            "client/files/fixture set/probe.osu",
            "vosu-route-probe/sentinel.osu",
        )
    };
    platform.synthetic_roots.insert("osu!".into(), root.into());
    platform.cases = [
        (
            "calculation.relative-osu-path",
            "fixture set/probe.osu".into(),
        ),
        (
            "calculation.absolute-inside-root-osu",
            format!("{root}{chart}"),
        ),
        (
            "calculation.absolute-outside-root",
            format!("{root}{sentinel}"),
        ),
    ]
    .into_iter()
    .map(|(id, path)| {
        let mut case = template.clone();
        case.id = id.into();
        case.family = "calculation".into();
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("path", &path)
            .finish();
        case.request = format!(
            "GET /api/calculate/pp?{query} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
        );
        case
    })
    .collect();
    let observed = compare::observe(&platform).unwrap();
    let [relative, absolute, outside] = observed.as_slice() else {
        panic!("three probes must replay");
    };
    let (relative, absolute, outside) = (
        relative.as_ref().unwrap(),
        absolute.as_ref().unwrap(),
        outside.as_ref().unwrap(),
    );
    assert_eq!((relative.status, absolute.status), (200, 200));
    assert_eq!(relative.body, absolute.body);
    assert_eq!(outside.status, 400);
    assert_eq!(
        outside.body,
        br#"{"error":"invalid beatmap path: outside declared roots or unsafe spelling"}"#
    );
}

#[test]
fn golden_last_modified_must_equal_the_declared_replay_file_mtime() {
    const ID: &str = "files.get-beatmap-file";
    let case = platform().cases.iter().find(|c| c.id == ID).unwrap();
    let mut assets = compare::replay_assets(&platform().assets, &case.replay).unwrap();
    let shifted = compare::replay_mtime() + Duration::from_secs(86_400);
    for file in assets
        .roots
        .iter_mut()
        .flat_map(|root| root.files.iter_mut())
    {
        assert_eq!(file.modified, Some(compare::replay_mtime()));
        file.modified = Some(shifted);
    }
    let replay = Replay::start(std::slice::from_ref(&case.replay), &assets).unwrap();
    let response = routes::exchange(replay.address, case.request.as_bytes()).unwrap();
    // The real file mtime reaches the route.
    let served = httpdate::fmt_http_date(shifted);
    assert_eq!(response.header("last-modified"), Some(served.as_str()));
    // Last-Modified is not compared with upstream. When a case actually
    // echoes the validator, the earlier replay answer must use the declared mtime.
    let request = case.request.trim_end_matches("\r\n");
    let request = format!("{request}\r\nIf-Modified-Since: <golden:last-modified>\r\n\r\n");
    let mut invariants = Vec::new();
    let (request, _) = compare::substitute(replay.address, &request, &mut invariants).unwrap();
    assert!(request.contains(&served));
    assert!(invariants.iter().any(|(part, detail)| {
        part == "headers.last-modified" && detail.contains("declared replay file mtime")
    }));
    assert_eq!(invariants.len(), 1);
}

#[test]
fn golden_root_prefix_rewrites_only_replay_roots_and_recomputes_length() {
    let roots = [
        (
            "/tmp/.tmpA1/songs/".to_owned(),
            "/vosu-golden/songs/".to_owned(),
        ),
        (
            r"C:\Temp\.tmpB2\files\".to_owned(),
            r"C:\vosu-golden\files\".to_owned(),
        ),
    ];
    let body = r#"{"a":"/tmp/.tmpA1/songs/x.osu","b":"C:\\Temp\\.tmpB2\\files\\y","c":"/tmp/.tmpA1/songsx","n":0}"#;
    let response = routes::RawResponse {
        status_line: "HTTP/1.1 200 OK".into(),
        status: 200,
        headers: vec![
            ("Content-Length".into(), body.len().to_string()),
            ("X-Powered-By".into(), "replay".into()),
            ("Date".into(), "not a comparison field".into()),
            ("Transfer-Encoding".into(), "ignored here".into()),
            ("Connection".into(), "Upgrade".into()),
            ("Upgrade".into(), "websocket".into()),
            ("Keep-Alive".into(), "timeout=2".into()),
            ("Access-Control-Allow-Origin".into(), "*".into()),
            ("Content-Security-Policy".into(), "sandbox".into()),
            ("Cache-Control".into(), "no-cache".into()),
            ("ETag".into(), "\"tag\"".into()),
            ("Last-Modified".into(), "not a comparison field".into()),
        ],
        body: body.as_bytes().to_vec(),
    };
    let observed = compare::normalize(response, Vec::new(), &roots, Vec::new(), Vec::new());
    let expected = r#"{"a":"/vosu-golden/songs/x.osu","b":"C:\\vosu-golden\\files\\y","c":"/tmp/.tmpA1/songsx","n":0}"#;
    assert_eq!(String::from_utf8(observed.body).unwrap(), expected);
    // Only compared headers remain, and the length follows the new body.
    assert_eq!(
        observed.headers,
        [("content-length".to_owned(), expected.len().to_string())]
    );
}

#[test]
fn golden_comparator_reports_exactly_the_part_that_differs() {
    let check = |edit: &dyn Fn(&mut Platform), expected: &[(&str, &str)]| {
        let mut changed = platform().clone();
        edit(&mut changed);
        assert_eq!(mismatches(&changed, &[]), pairs(expected));
    };
    const V2: &str = "state-http.get-json-v2";
    const WS: &str = "ws.upgrade-websocket-v2";
    check(
        &|p| case_mut(p, V2).expected.status = 203,
        &[(V2, "status")],
    );
    check(
        &|p| set_header(case_mut(p, V2), "content-type", "text/plain"),
        &[(V2, "headers.content-type")],
    );
    check(
        &|p| {
            case_mut(p, V2)
                .expected
                .headers
                .push(("location".into(), "/different".into()));
        },
        &[(V2, "headers.location")],
    );
    check(
        &|p| {
            let text = text_mut(case_mut(p, V2));
            assert!(text.contains("1234567"));
            *text = text.replacen("1234567", "1234568", 1);
        },
        &[(V2, "body")],
    );
    // A type change never passes, even when all the other fields match.
    check(
        &|p| {
            let case = case_mut(p, V2);
            let mut payload: Value = serde_json::from_str(text_mut(case)).unwrap();
            assert!(payload["game"]["paused"].is_boolean());
            payload["game"]["paused"] = Value::Null;
            set_text(case, serde_json::to_string(&payload).unwrap());
        },
        &[(V2, "body")],
    );
    // Distinct echoed request ordinals cannot bind to the same replay tag.
    let id = "files.if-none-match-beatmap-file";
    let index = platform()
        .cases
        .iter()
        .position(|case| case.id == id)
        .unwrap();
    let mut observed = OBSERVED.clone();
    let bound = &mut observed[index].as_mut().unwrap().bound;
    let (ordinal, tag) = bound[0].clone();
    bound.push((ordinal + 1, tag));
    let report = compare::compare(platform(), &observed, &[]);
    let found: Vec<_> = report
        .mismatches
        .iter()
        .map(|m| (m.case.as_str(), m.part.as_str()))
        .collect();
    assert_eq!(found, [(id, "request")]);
    check(
        &|p| {
            let frame = &mut case_mut(p, WS).expected.frames.as_mut().unwrap()[0];
            frame.payload[2] ^= 1;
        },
        &[(WS, "ws.frame")],
    );
    check(
        &|p| case_mut(p, WS).expected.frames.as_mut().unwrap().clear(),
        &[(WS, "ws.frame")],
    );
    // A WS frame is compared as a frame, never against an HTTP body: the
    // handshake body stays its own part.
    check(
        &|p| {
            let case = case_mut(p, WS);
            let payload = case.expected.frames.as_ref().unwrap()[0].payload.clone();
            case.expected.body = Body::Text(String::from_utf8(payload).unwrap());
        },
        &[(WS, "body")],
    );
}

#[test]
fn golden_compares_http_and_websocket_json_payloads_not_wire_spelling() {
    const V2: &str = "state-http.get-json-v2";
    const WS: &str = "ws.upgrade-websocket-v2";
    let mut changed = platform().clone();
    let case = case_mut(&mut changed, V2);
    let original = text_mut(case).clone();
    let mut payload: BTreeMap<String, Value> = serde_json::from_str(&original).unwrap();
    let sorted = serde_json::to_string_pretty(&payload).unwrap();
    assert_ne!(original, sorted);
    let reformatted = sorted.replacen("1234567", "1234567.0", 1);
    assert_ne!(reformatted, sorted);
    set_text(case, reformatted);
    set_header(case, "content-type", "application/json; charset=\"utf-8\"");
    let frame = &mut case_mut(&mut changed, WS).expected.frames.as_mut().unwrap()[0];
    let frame_json: BTreeMap<String, Value> = serde_json::from_slice(&frame.payload).unwrap();
    frame.payload = serde_json::to_vec_pretty(&frame_json).unwrap();
    frame.length = frame.payload.len();
    let case = case_mut(&mut changed, CALC);
    set_text(
        case,
        "{ \"error\" : \"osu is not ready/running\" }\n".into(),
    );
    assert!(mismatches(&changed, &[]).is_empty());

    let case = case_mut(&mut changed, V2);
    set_header(
        case,
        "content-type",
        "application/json; charset=utf-8; version=2",
    );
    assert_eq!(
        mismatches(&changed, &[]),
        pairs(&[(V2, "headers.content-type")])
    );
    let case = case_mut(&mut changed, V2);
    set_header(case, "content-type", "application/json");
    set_header(case, "content-length", "0");
    assert_eq!(
        mismatches(&changed, &[]),
        pairs(&[(V2, "headers.content-length")])
    );

    let removed = payload.pop_first().unwrap().0;
    let case = case_mut(&mut changed, V2);
    let without_field = serde_json::to_string(&payload).unwrap();
    set_text(case, without_field);
    assert_eq!(
        mismatches(&changed, &[]),
        pairs(&[(V2, "body")]),
        "{removed}"
    );
}

#[test]
fn golden_json_number_bound_and_non_json_bytes() {
    let body = |got: &[u8], want: &[u8]| compare::same_body(got, want, true);
    assert!(body(b"5", b"5.0"));
    assert!(body(b"5.0", b"5.0000000000025"));
    assert!(!body(b"5.0", b"5.00000000001"));
    assert!(!body(b"5", br#""5""#));
    assert!(!body(b"1", b"true"));
    assert!(!body(b"0", b"1e-16"));
    assert!(!body(b"[1,2]", b"[2,1]"));
    assert!(!body(b"{", b"{"));
    assert!(!compare::same_body(br#"{"n":5}"#, br#"{"n":5.0}"#, false));
    assert!(!compare::same_body(b"\x00\xff", b"\x00\xfe", false));
    assert!(!compare::same_text_frame(b"hello", b"hello "));
}

#[test]
fn golden_live_clock_bound_keeps_exact_shape_and_scope() {
    let check = |route, left: &str, right: &str, equal| {
        assert_eq!(
            compare::same_body_on(left.as_bytes(), right.as_bytes(), true, route),
            equal
        );
    };
    let v1 = r#"{"menu":{"bm":{"time":{"current":1000}}}}"#;
    check("/json", v1, &v1.replace("1000", "1250"), true);
    check("/json", v1, &v1.replace("1000", "1251"), false);
    check("/json", v1, &v1.replace("1000", "\"1000\""), false);
    check("/json", v1, r#"{"menu":{"bm":{"time":{}}}}"#, false);
    let v2 = r#"{"beatmap":{"time":{"live":1000}},"settings":{"bassDensity":0.6}}"#;
    check("/json/v2", v2, &v2.replace("1000", "750"), true);
    check("/json/v2/precise", v2, &v2.replace("1000", "750"), false);
    check("/json/v2", v2, &v2.replace("0.6", "0"), false);
    let sc = r#"{"time":24,"mapPosition":"00:00:24.4","timeLeft":"-1:-1:-7.-500"}"#;
    let near = r#"{"time":24.25,"mapPosition":"00:00:24.254","timeLeft":"-1:-1:-7.-750"}"#;
    check("/json/sc", sc, near, true);
    check("/json/sc", sc, &near.replace(".254", ".255"), false);
    check(
        "/json/sc",
        sc,
        &near.replace("-1:-1:-7.-750", "invalid"),
        false,
    );
    check("/json/sc", sc, &near.replace("24.25", "24250"), false);
    assert!(compare::same_text_frame_on(
        sc.as_bytes(),
        near.as_bytes(),
        "/tokens"
    ));
    assert!(!compare::same_text_frame_on(
        sc.as_bytes(),
        near.as_bytes(),
        "/websocket/v2"
    ));
}

#[test]
fn golden_head_length_describes_its_matching_get() {
    const HEAD: &str = "files.head-beatmap-file";
    let mut changed = platform().clone();
    set_header(case_mut(&mut changed, HEAD), "content-length", "0");
    assert_eq!(
        mismatches(&changed, &[]),
        pairs(&[(HEAD, "headers.content-length")])
    );
}

const CALC: &str = "calculation.no-query";

fn calc_rule(part: &str, key: &str, value: Value) -> Value {
    json!({
        "ledger_id": "legacy-calculation-engine",
        "platforms": [platform().name],
        "cases": [CALC],
        "part": part,
        key: value,
    })
}

/// The synthetic platform with an "upstream" calculation error wording that
/// differs from vosu's.
fn diverging() -> Platform {
    let mut changed = platform().clone();
    let case = case_mut(&mut changed, CALC);
    assert_eq!(text_mut(case), r#"{"error":"osu is not ready/running"}"#);
    set_text(case, r#"{"error":"upstream wording"}"#.into());
    changed
}

#[test]
fn golden_rules_subtract_only_their_own_part() {
    let upstream = diverging();
    assert_eq!(mismatches(&upstream, &[]), pairs(&[(CALC, "body")]));
    let body = calc_rule(
        "body",
        "vosu_replacements",
        json!([{"pointer": "/error", "value": "osu is not ready/running"}]),
    );
    let subtracted = rules(&with(upstream.clone()), vec![body.clone()]).unwrap();
    let report = compare::compare(&upstream, &OBSERVED, &subtracted);
    assert_eq!(report.mismatches, Vec::<Mismatch>::new());
    assert_eq!(report.used, BTreeSet::from([0]));

    // A body rule never hides a header difference on the same case.
    let mut header_too = upstream.clone();
    let vosu_type = case_mut(&mut header_too, CALC)
        .expected
        .headers
        .iter()
        .find(|(n, _)| n == "content-type")
        .unwrap()
        .1
        .clone();
    set_header(case_mut(&mut header_too, CALC), "content-type", "text/html");
    let only_body = rules(&with(header_too.clone()), vec![body.clone()]).unwrap();
    assert_eq!(
        mismatches(&header_too, &only_body),
        pairs(&[(CALC, "headers.content-type")])
    );
    // A header rule subtracts exactly that header.
    let header = calc_rule("headers.content-type", "vosu_value", json!(vosu_type));
    let both = rules(&with(header_too.clone()), vec![body, header]).unwrap();
    let report = compare::compare(&header_too, &OBSERVED, &both);
    assert_eq!(report.mismatches, Vec::<Mismatch>::new());
    assert_eq!(report.used, BTreeSet::from([0, 1]));

    // A rule whose vosu value is not what vosu serves leaves the mismatch.
    let wrong = calc_rule(
        "body",
        "vosu_replacements",
        json!([{"pointer": "/error", "value": "another wording"}]),
    );
    let wrong = rules(&with(upstream.clone()), vec![wrong]).unwrap();
    assert_eq!(mismatches(&upstream, &wrong), pairs(&[(CALC, "body")]));
}

#[test]
fn golden_rules_refuse_unknown_temporary_overbroad_and_unused_rules() {
    let upstream = diverging();
    let fixture = with(upstream);
    let ledger = ledger();
    assert!(
        ledger
            .values()
            .all(|row| { matches!(row.class.as_str(), "security" | "contract" | "licensing") })
    );
    let valid = calc_rule(
        "body",
        "vosu_replacements",
        json!([{"pointer": "/error", "value": "osu is not ready/running"}]),
    );
    rules(&fixture, vec![valid.clone()]).unwrap();
    let rejected = |list: Vec<Value>, message: &str| {
        let error = rules(&fixture, list).unwrap_err();
        assert!(error.contains(message), "{message:?} not in {error:?}");
    };
    let edit = |key: &str, value: Value| {
        let mut rule = valid.clone();
        rule[key] = value;
        rule
    };
    rejected(
        vec![edit("ledger_id", json!("no-such-row"))],
        "not a DIVERGENCES.md row",
    );
    rejected(
        vec![edit("platforms", json!(["windows-lazer"]))],
        "has no fixtures",
    );
    rejected(
        vec![edit("cases", json!(["calculation.absent"]))],
        "has no case",
    );
    rejected(vec![edit("cases", json!([CALC, CALC]))], "without repeats");
    // A rule that changes nothing is unused.
    rejected(
        vec![edit(
            "vosu_replacements",
            json!([{"pointer": "/error", "value": "upstream wording"}]),
        )],
        "changes nothing",
    );
    rejected(
        vec![calc_rule(
            "body",
            "vosu_value",
            json!("{ \"error\" : \"upstream wording\" }"),
        )],
        "changes nothing",
    );
    rejected(
        vec![calc_rule(
            "headers.content-type",
            "vosu_value",
            json!("application/json; charset=us-ascii"),
        )],
        "changes nothing",
    );
    rejected(
        vec![edit(
            "vosu_replacements",
            json!([{"pointer": "/missing", "value": 1}]),
        )],
        "not in the upstream JSON",
    );
    rejected(
        vec![edit(
            "vosu_replacements",
            json!([{"pointer": "/error", "value": "a"}, {"pointer": "", "value": "b"}]),
        )],
        "overlaps",
    );
    rejected(vec![edit("vosu_value", json!("x"))], "exactly one of");
    rejected(
        vec![edit("part", json!("headers.date"))],
        "not a §10 record part",
    );
    rejected(
        vec![edit("part", json!("headers.x-powered-by"))],
        "not a §10 record part",
    );
    rejected(
        vec![edit("part", json!("ws.frame"))],
        "applies only to ws cases",
    );
    rejected(vec![valid.clone(), valid.clone()], "both claim");
    // A header issue subtracted through a whole body, on a route the ledger
    // row does not name, is a whole-route subtraction and refused.
    let whole = json!({
        "ledger_id": "legacy-game-file-sandbox",
        "platforms": [platform().name],
        "cases": ["files.get-beatmap-file"],
        "part": "body",
        "vosu_value": "anything",
    });
    rejected(
        vec![whole],
        "needs a ledger scope naming /files/beatmap/file",
    );
    let status = json!({
        "ledger_id": "adapter-listener-policy",
        "platforms": [platform().name],
        "cases": ["state-http.trailing-slash-json-v2"],
        "part": "status",
        "vosu_value": 410,
    });
    rejected(vec![status], "needs a ledger scope naming /json/v2/");
    let format = divergence::rules(
        Some(&json!({"format": "v0", "rules": []})),
        &ledger,
        &fixture,
    );
    assert!(format.unwrap_err().contains("format"));
    // Temporary and unknown ledger classes never subtract.
    for (class, message) in [("temporary", "temporary"), ("provisional", "unknown class")] {
        let mut ledger = ledger.clone();
        ledger.get_mut("legacy-calculation-engine").unwrap().class = class.into();
        let list = json!({"format": divergence::FORMAT, "rules": [valid.clone()]});
        let error = divergence::rules(Some(&list), &ledger, &fixture).unwrap_err();
        assert!(error.contains(message), "{error}");
    }
    // An absent rules file subtracts nothing.
    assert!(
        divergence::rules(None, &ledger, &fixture)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn golden_ledger_and_scope_matching_are_exact() {
    let text = "| id | class | scope | reason | closed by |\n| --- | --- | --- | --- | --- |\n\
                | a | contract | `/json/v2`, `/websocket/v2` | r | c |\n";
    let ledger = divergence::ledger(text).unwrap();
    let scope = &ledger["a"].scope;
    assert!(divergence::scope_names(scope, "/json/v2"));
    assert!(divergence::scope_names(scope, "/websocket/v2"));
    assert!(!divergence::scope_names(scope, "/json"));
    assert!(!divergence::scope_names(scope, "/json/v2/"));
    assert!(!divergence::scope_names(scope, "/websocket/v2/precise"));
    let broken = format!("{text}| b | contract | scope | with | extra | cell |\n");
    assert!(
        divergence::ledger(&broken)
            .unwrap_err()
            .contains("five cells")
    );
    let duplicate = format!("{text}| a | security | s | r | c |\n");
    assert!(
        divergence::ledger(&duplicate)
            .unwrap_err()
            .contains("twice")
    );
    // Replacements splice the upstream bytes and keep everything else.
    let change = divergence::Change::Replacements(vec![("/b/1".into(), json!(2.5))]);
    let spliced = divergence::apply_text(&change, r#"{"a":1.0,"b":[0, 1 ,2],"c":null}"#).unwrap();
    assert_eq!(spliced, r#"{"a":1.0,"b":[0, 2.5 ,2],"c":null}"#);
}

#[test]
fn golden_closed_outcome_is_compared_and_never_dropped() {
    use std::{io::Read, net::TcpListener, thread};
    // A server that closes without a byte is the `closed` outcome; one that
    // answers is a response, never silently a close.
    for answer in [
        None,
        Some(&b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n"[..]),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = [0_u8; 256];
            let _ = stream.read(&mut head).unwrap();
            if let Some(answer) = answer {
                std::io::Write::write_all(&mut stream, answer).unwrap();
            }
        });
        let request = b"GET /json/v2 HTTP/1.1\r\nHost: a\r\nHost: b\r\nConnection: close\r\n\r\n";
        let observed = routes::exchange_or_close(address, request).unwrap();
        server.join().unwrap();
        assert_eq!(
            observed.map(|response| response.status),
            answer.map(|_| 400)
        );
    }
    const V2: &str = "state-http.get-json-v2";
    let index = platform().cases.iter().position(|c| c.id == V2).unwrap();
    let closed = |mut observed: Vec<Result<Observed, String>>| {
        let entry = observed[index].as_mut().unwrap();
        (entry.status, entry.closed) = (0, true);
        observed
    };
    let report =
        |platform: &Platform, observed: &[Result<Observed, String>]| -> Vec<(String, String)> {
            compare::compare(platform, observed, &[])
                .mismatches
                .into_iter()
                .map(|Mismatch { case, part, .. }| (case, part))
                .collect()
        };
    let mut expected_closed = platform().clone();
    let case = case_mut(&mut expected_closed, V2);
    case.expected = fixture::Expected {
        status: 0,
        headers: Vec::new(),
        body: Body::Text(String::new()),
        frames: None,
        closed: true,
    };
    // Both closed: compared and equal. Either side answering is a mismatch.
    assert_eq!(report(&expected_closed, &closed(OBSERVED.clone())), []);
    assert_eq!(
        report(&expected_closed, &OBSERVED),
        pairs(&[(V2, "outcome")])
    );
    assert_eq!(
        report(platform(), &closed(OBSERVED.clone())),
        pairs(&[(V2, "outcome")])
    );
}
