use super::*;
use http::StatusCode;
use proptest::prelude::*;
use serde_json::json;
use std::sync::LazyLock;
use vosu_adapter_gosumemory as gm;
use vosu_adapter_streamcompanion as sc;
use vosu_plugin_api::{CborValue as Cbor, StateEntry};

fn entry<'a>(capture: &'a mut CapturedSelection, pointer: &str) -> &'a mut StateEntry {
    Arc::make_mut(&mut capture.values)
        .iter_mut()
        .find(|e| e.ns == "vosu.osu" && e.pointer == pointer)
        .unwrap()
}

fn field<'a>(value: &'a mut Cbor, key: &str) -> &'a mut Cbor {
    value
        .as_map_mut()
        .unwrap()
        .iter_mut()
        .find_map(|(k, v)| (k.as_text() == Some(key)).then_some(v))
        .unwrap()
}

fn value<'a>(capture: &'a mut CapturedSelection, pointer: &str) -> &'a mut Cbor {
    entry(capture, pointer).value.as_mut().unwrap()
}

fn fail(error: impl ToString) -> CachedJson {
    CachedJson::Failed {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        body: serde_json::to_vec(&json!({"error": error.to_string()}))
            .unwrap()
            .into(),
    }
}

fn old_gm(capture: CapturedSelection) -> CachedJson {
    match gm::view::View::decode(capture) {
        Err(gm::Error::NotReady) => CachedJson::NotReady,
        Err(err) => fail(err),
        Ok(view) => gm::encode(&view).map_or_else(fail, CachedJson::Ready),
    }
}

fn old_sc(capture: CapturedSelection) -> CachedJson {
    match sc::view::View::decode(capture) {
        Err(sc::Error::NotReady) => CachedJson::NotReady,
        Err(err) => fail(err),
        Ok(view) => sc::encode(&view, None).map_or_else(fail, CachedJson::Ready),
    }
}

fn gm_image() -> CapturedSelection {
    static IMAGE: LazyLock<CapturedSelection> =
        LazyLock::new(|| fixture::capture(&fixture::source(), &gm::view::selectors()));
    IMAGE.clone()
}

fn sc_image() -> CapturedSelection {
    static IMAGE: LazyLock<CapturedSelection> =
        LazyLock::new(|| fixture::capture(&fixture::source(), &sc::view::selectors()));
    IMAGE.clone()
}

fn object(x: serde_json::Value) -> Cbor {
    Cbor::serialized(&x).unwrap()
}

fn play_mutation(c: &mut CapturedSelection, mutation: u8, score: f64, errors: Vec<i16>) {
    *value(c, "/play/score") = Cbor::Float(score);
    *value(c, "/play/hitErrors/all") = Cbor::Array(
        errors
            .iter()
            .map(|&n| Cbor::Float(f64::from(n) / 8.0))
            .collect(),
    );
    match mutation {
        0 => *value(c, "/play/score") = Cbor::Integer(5.into()),
        1 => entry(c, "/play/score").value = None,
        2 => *value(c, "/play/mods") = Cbor::Array(vec![]),
        3 => value(c, "/play/hitErrors/all")
            .as_array_mut()
            .unwrap()
            .push(Cbor::Integer(7.into())),
        4 => value(c, "/play/rank")
            .as_map_mut()
            .unwrap()
            .push((Cbor::Text("current".into()), Cbor::Text("S".into()))),
        5 => value(c, "/play/rank")
            .as_map_mut()
            .unwrap()
            .push((Cbor::Integer(1.into()), Cbor::Null)),
        6 => {
            // The malformed score precedes the errored profile in the old decoder.
            *value(c, "/play/score") = Cbor::Bool(true);
            entry(c, "/profile").error = Some(vosu_plugin_api::ErrorInfo {
                code: "unavailable".into(),
                message: "no profile sample".into(),
            });
        }
        7 => {
            // Missing precedes malformed, in the opposite array order.
            entry(c, "/play/score").value = None;
            *value(c, "/profile") = Cbor::Bool(false);
        }
        8 => *value(c, "/play/score") = Cbor::Tag(42, Box::new(Cbor::Float(score))),
        9 => value(c, "/play/rank").as_map_mut().unwrap().extend([
            (Cbor::Text("ignored".into()), Cbor::Null),
            (Cbor::Text("ignored".into()), Cbor::Bool(false)),
        ]),
        _ => {}
    }
}

fn pending_tourney(c: &mut CapturedSelection, history: Cbor) {
    *value(c, "/tourneyAvailability") = Cbor::Text("pending".into());
    let mut tourney = object(json!({
        "ipcState": 0, "bestOf": 0, "team": {"left": "", "right": ""},
        "points": {"left": 0, "right": 0}, "scoreVisible": false, "starsVisible": false,
        "chat": [], "totalScore": {"left": 0, "right": 0}, "clients": [{
            "team": "left", "user": {"id": 1, "name": "Player", "country": "JP",
                "accuracy": 98, "rankedScore": 123, "playCount": 4, "globalRank": 3, "totalPP": 100},
            "play": {"playerName": "Player", "mode": {"number": 0}, "score": 1, "accuracy": 98,
                "combo": {"current": 1, "max": 2}, "healthRaw": {"normal": 200.0, "smooth": 190.0},
                "rawJudgements": {"miss": 0, "meh": 0, "ok": 0, "good": 0, "great": 1, "perfect": 0},
                "statistics": {"sliderEndHits": 0, "smallTickHit": 0, "largeTickHit": 0,
                    "smallTickMiss": 0, "largeTickMiss": 0, "largeBonus": 0, "sliderBreaks": 0},
                "hitErrors": {"all": []}, "mods": {"number": 0, "name": "NM"},
                "rank": {"current": "A", "maxThisPlay": "S"}, "unstableRate": 0}
        }]
    }));
    let client = &mut field(&mut tourney, "clients").as_array_mut().unwrap()[0];
    *field(field(field(client, "play"), "hitErrors"), "all") = history;
    *value(c, "/tourney") = tourney;
}

fn assert_outcome(
    provider: &BusStateProvider,
    route: StateRoute,
    filter: &str,
    expected: CachedJson,
) -> Result<(), TestCaseError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let actual = runtime.block_on(provider.cached_json(route));
    prop_assert_eq!(actual.clone().status_body(), expected.clone().status_body());
    prop_assert_eq!(&actual, &expected);
    let snapshot = provider.snapshot().unwrap();
    let filtered = snapshot.encode_filtered(&[Filter::Field(filter.into())]);
    let unfiltered = snapshot.encode_unfiltered();
    prop_assert_eq!(filtered.is_ok(), unfiltered.is_ok());
    prop_assert_eq!(unfiltered.is_ok(), matches!(expected, CachedJson::Ready(_)));
    Ok(())
}

proptest! {
    #![proptest_config(vosu_proptest::vosu_proptest_config())]

    #[test]
    fn prop_gosumemory_capture_matches_legacy_http(
        mutation in 0_u8..20, score in -10_000.0..10_000_000.0,
        errors in proptest::collection::vec(any::<i16>(), 0..12), reverse in any::<bool>(),
        lazer in any::<bool>(),
    ) {
        let mut capture = gm_image();
        if lazer { capture.session.as_mut().unwrap().variant = "lazer".into(); }
        play_mutation(&mut capture, mutation, score, errors);
        match mutation {
            10..=12 => pending_tourney(&mut capture, Cbor::Array(vec![match mutation {
                10 => Cbor::Float(score), 11 => Cbor::Integer(5.into()), _ => Cbor::Bool(false),
            }])),
            13 => {
                let graph = field(value(&mut capture, "/performance"), "graph");
                *field(graph, "primary") = Cbor::Array(vec![Cbor::Bool(false)]);
            }
            14 => *field(field(value(&mut capture, "/beatmap"), "time"), "live") = Cbor::Integer(40.into()),
            15 => {
                let entries = Arc::make_mut(&mut capture.values);
                entries.iter_mut().find(|e| e.pointer == "/play/score").unwrap().pointer.clear();
            }
            _ => {}
        }
        if reverse { Arc::make_mut(&mut capture.values).reverse(); }
        let expected = old_gm(capture.clone());
        let requester = Requester::new(capture);
        let provider = BusStateProvider::new(Schema::V1, requester, Arc::new(gm::provider::Provider), Duration::from_secs(1));
        assert_outcome(&provider, StateRoute::V1, "gameplay", expected)?;
    }

    #[test]
    fn prop_streamcompanion_capture_matches_legacy_http(
        mutation in 0_u8..20, score in -10_000.0..10_000_000.0,
        errors in proptest::collection::vec(any::<i16>(), 0..12), reverse in any::<bool>(),
        lazer in any::<bool>(),
    ) {
        let mut capture = sc_image();
        if lazer { capture.session.as_mut().unwrap().variant = "lazer".into(); }
        play_mutation(&mut capture, mutation, score, errors);
        match mutation {
            10..=13 => *field(value(&mut capture, "/play/mods"), "array") = object(match mutation {
                10 => json!([{"acronym":"HD"}]),
                11 => json!([false]),
                12 => json!([{"acronym": 7}]),
                _ => json!([{"acronym":"DT", "settings":["not a map"]}]),
            }),
            14 => *value(&mut capture, "/leaderboard") = Cbor::Array(vec![Cbor::Null]),
            15 => *value(&mut capture, "/performance/accuracy") = Cbor::Map(vec![
                (Cbor::Text("90".into()), Cbor::Float(score)),
                (Cbor::Text("90".into()), Cbor::Float(score + 1.0)),
                (Cbor::Text("090".into()), Cbor::Float(2.0)),
            ]),
            16 => {
                let entries = Arc::make_mut(&mut capture.values);
                entries.iter_mut().find(|e| e.pointer == "/play/score").unwrap().pointer.clear();
            }
            _ => {}
        }
        if reverse { Arc::make_mut(&mut capture.values).reverse(); }
        let expected = old_sc(capture.clone());
        let requester = Requester::new(capture);
        let sc = Arc::new(sc::provider::Provider::new(requester.clone()));
        let provider = BusStateProvider::new(Schema::StreamCompanion, requester, sc, Duration::from_secs(1));
        assert_outcome(&provider, StateRoute::StreamCompanion, "score", expected)?;
    }
}

#[tokio::test]
async fn ready_null_tourney_is_an_http_encoding_failure() {
    let mut capture = gm_image();
    *value(&mut capture, "/tourneyAvailability") = Cbor::Text("ready".into());
    entry(&mut capture, "/tourney").value = Some(Cbor::Null);
    let provider = BusStateProvider::new(
        Schema::V1,
        Requester::new(capture),
        Arc::new(gm::provider::Provider),
        Duration::from_secs(1),
    );
    let http = provider.cached_json(StateRoute::V1).await;
    assert!(matches!(http, CachedJson::Failed { .. }));
    assert_eq!(
        http.clone().status_body(),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Bytes::from_static(br#"{"error":"state is not ready"}"#),
        )
    );
    #[cfg(feature = "test-harness")]
    assert_eq!(provider.capture_for_harness().unwrap().http, http);
}
