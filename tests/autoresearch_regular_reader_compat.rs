#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
// Keep benchmark and correctness fixture bytes identical; no second decoder or graph.
#[path = "../benches/autoresearch_regular_reader.rs"]
mod benchmark;
// Keeps the shared bench entry reachable here, so it is neither dead code nor an exception.
const _: fn() = benchmark::benches;

#[test]
fn native_regular_capture_decodes_all_selected_states() {
    for lazer in [true, false] {
        for status in [0, 2, 7] {
            let mut fixture = benchmark::fixture::Fixture::new(lazer, status);
            let snapshot = fixture.capture();
            fixture.assert_snapshot(&snapshot);
            let (snapshot, calls, bytes) = fixture.measured_capture();
            fixture.assert_snapshot(&snapshot);
            assert!(calls > 20, "successful capture must read a populated graph");
            assert!(bytes > 100, "successful capture must read populated fields");
        }
    }
}

#[test]
fn native_regular_result_preserves_long_utf16_and_memory_failure() {
    use benchmark::fixture::{Fixture, has_expected_result};
    use vosu_osu_model::memory::Menu;
    use vosu_plugin_api::memory::{MemoryError, ReadStatus};

    // Non-ASCII, including surrogate pairs beyond the inlined string head.
    let title = format!("{}終", "長い🎵 ".repeat(160));
    let snapshot = Fixture::result_guard(&title, false).capture();
    let Some(Ok(ReadStatus::Ready(Menu::Full(menu)))) = snapshot.menu() else {
        panic!("expected a complete map in result state");
    };
    assert_eq!(menu.title, title);
    assert!(has_expected_result(&snapshot));

    let snapshot = Fixture::result_guard("Title", true).capture();
    assert!(matches!(snapshot.global(), Ok(ReadStatus::Ready(_))));
    assert!(matches!(
        snapshot.result_screen(),
        Some(Err(MemoryError::Read { .. }))
    ));
    assert!(
        !has_expected_result(&snapshot),
        "a dropped result must fail the benchmark oracle"
    );
}
