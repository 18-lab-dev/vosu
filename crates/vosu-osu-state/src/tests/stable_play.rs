//! The production stable reader and reducer over a synthetic mania play.
use super::*;
use vosu_osu_calc::progressive::ProgressiveAttributes;
use vosu_osu_reader::memory::stable::{StableMemory, StablePatterns};
use vosu_osu_reader::process::{ProcessHandle, ScanBackend};
use vosu_plugin_api::memory::{
    BatchScanResult, MemoryError, MemoryRegion, Pattern, ProcessBitness, ProcessMemory, ReadRequest,
};

const COUNTS: usize = 0x1888;
const CLOCK: usize = 0x1210;
const SCORE: usize = 0x1800;
const ACCURACY: usize = 0x192c;
const CHECKSUM: usize = 0x2000;
const ERROR_LIST: usize = 0x19a0;
const ERRORS: usize = 0x1a00;
const SPEED_CODE: usize = 0x2300;

const PATTERNS: StablePatterns = StablePatterns {
    base_addr: 0x200,
    play_time_addr: 0x300,
    chat_checker_ptr: 0x400,
    skin_data_addr: 0x500,
    settings_class_addr: 0x600,
    configuration_addr: 0x700,
    bindings_addr: 0x800,
    rulesets_addr: 0x900,
    can_run_slowly_addr: 0xa00,
    status_ptr: 0xb00,
    menu_mods_ptr: 0xc00,
    get_audio_length_ptr: 0xd00,
    user_profile_ptr: 0xe00,
    raw_login_status_ptr: 0xf00,
    spectating_user_ptr: 0x1000,
    game_time_ptr: 0x1100,
};

struct Game(Mutex<Vec<u8>>);

impl Game {
    fn put(&self, address: usize, value: &[u8]) {
        lock(&self.0)[address..address + value.len()].copy_from_slice(value);
    }
    fn i32(&self, address: usize, value: i32) {
        self.put(address, &value.to_le_bytes());
    }
    fn string(&self, address: usize, text: &str) {
        self.i32(address + 4, text.len() as i32);
        for (index, unit) in text.encode_utf16().enumerate() {
            self.put(address + 8 + 2 * index, &unit.to_le_bytes());
        }
    }

    /// Five seconds into a mania play with nothing judged yet.
    fn playing() -> Arc<Self> {
        let game = Arc::new(Self(Mutex::new(vec![0; 0x2800])));
        let (checksum, filename, folder, empty) = (CHECKSUM, 0x2080, 0x2100, 0x2180);
        game.string(checksum, "0123456789abcdef0123456789abcdef");
        game.string(filename, "map.osu");
        game.string(folder, "folder");
        for (holder, target) in [
            (0xb00, 0x1200),
            (0x305, CLOCK),
            (0xc00, 0x1220),
            (0x400, 0x1230),
            (0xa46, 0x1240),
            (0x1100, 0x1250),
            (0x608, 0x1300),
            (0x13b8, 0x1400),
            (0x1404, folder),
            (0x1304, 0x1420),
            // Ruleset, game, score, health, accuracy, mods.
            (0x8f5, 0x1440),
            (0x1444, 0x1500),
            (0x1564, 0x1700),
            (0x1738, SCORE),
            (0x1740, 0x1900),
            (0x1748, 0x1920),
            (0x181c, 0x1940),
            (0x1828, empty),
            (0x1834, 0x1960),
            (0x1838, ERROR_LIST),
            (ERROR_LIST + 4, ERRORS),
            // Selected beatmap and mode.
            (0x1f4, 0x1b00),
            (0x1b00, 0x1c00),
            (0x1cd, 0x1b10),
            (0xd00, 0x1b40),
            (0x1b40, 0x1b48),
            (0xe00, 0x1b60),
            (0xf00, 0x1b70),
            // Empty configuration and binding dictionaries.
            (0x700, 0x2200),
            (0x2200, 0x2210),
            (0x2218, 0x2280),
            (0x800, 0x2240),
            (0x2240, 0x2250),
            (0x2258, 0x2280),
            // Operand of the scroll-speed instruction the scan finds.
            (SPEED_CODE + 1, 0x2310),
        ] {
            game.i32(holder, target as i32);
        }
        for offset in [0x18, 0x1c, 0x24, 0x28, 0x64, 0x68, 0x7c, 0xac] {
            game.i32(0x1c00 + offset, empty as i32);
        }
        game.i32(0x1c6c, checksum as i32);
        game.i32(0x1c90, filename as i32);
        game.i32(0x1c78, folder as i32);
        game.i32(0x1200, GameState::Play.value());
        game.i32(CLOCK, 5_000);
        game.i32(SCORE + 0x64, 3);
        game.i32(0x1b10, 3);
        game.i32(0x2310, 28);
        game
    }

    /// Score fields in memory order: 100s, 300s, 50s, gekis, katus, misses, combo.
    fn score(&self, counts: [i16; 7], score: i32, accuracy: f64) {
        for (index, count) in counts.into_iter().enumerate() {
            self.put(COUNTS + 2 * index, &count.to_le_bytes());
        }
        self.put(SCORE + 0x68, &counts[6].to_le_bytes());
        self.i32(SCORE + 0x78, score);
        self.put(ACCURACY, &accuracy.to_le_bytes());
    }

    fn judge(&self, count: i16) {
        self.put(COUNTS + 2 * 3, &count.to_le_bytes());
        for index in 0..count as usize {
            self.i32(ERRORS + 8 + 4 * index, 3);
        }
        self.i32(ERROR_LIST + 0xc, i32::from(count));
    }
}

impl ProcessMemory for Game {
    fn read_exact(&self, address: usize, dst: &mut [u8]) -> Result<(), MemoryError> {
        let bytes = lock(&self.0);
        let source = bytes
            .get(address..address + dst.len())
            .ok_or_else(|| MemoryError::Read {
                address,
                len: dst.len(),
                message: "outside fixture".into(),
            })?;
        dst.copy_from_slice(source);
        Ok(())
    }
    fn read_many(&self, reads: &mut [ReadRequest<'_>]) -> Result<(), MemoryError> {
        reads
            .iter_mut()
            .try_for_each(|read| self.read_exact(read.address, read.dst))
    }
    fn readable_regions(&self) -> Result<Vec<MemoryRegion>, MemoryError> {
        Ok(Vec::new())
    }
}

/// A scan that stays outstanding until the gate opens.
struct GatedScan {
    started: AtomicBool,
    gate: Arc<(Mutex<bool>, Condvar)>,
}

impl ScanBackend for GatedScan {
    fn scan_all(&self, _: &Pattern) -> Result<Vec<usize>, MemoryError> {
        self.started.store(true, Ordering::Release);
        drop(
            self.gate
                .1
                .wait_while(lock(&self.gate.0), |open| !*open)
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        Ok(vec![SPEED_CODE])
    }
    fn scan_batch(&self, _: &[Pattern]) -> Result<Vec<BatchScanResult>, MemoryError> {
        unreachable!("the patterns are already resolved")
    }
}

struct LoadedMap;

impl StateCalculationBackend for LoadedMap {
    fn calculate(&self, request: StateCalculationRequest) -> StateCalculationFuture {
        Box::pin(async move {
            Ok(StateCalculationResult {
                key: request.key,
                beatmap: Some(BeatmapCalculationUpdate {
                    first_object_time: Some(0),
                    ..BeatmapCalculationUpdate::default()
                }),
                gameplay: None,
                result: None,
            })
        })
    }
}

#[derive(Default)]
struct Latest(Mutex<Option<Arc<StateBundleSnapshot>>>);

impl Latest {
    fn is(&self, predicate: impl FnOnce(&StateBundleSnapshot) -> bool) -> bool {
        lock(&self.0).as_deref().is_some_and(predicate)
    }
}

impl SnapshotPublisher<Arc<StateBundleSnapshot>> for Latest {
    fn publish(
        &self,
        publication: Arc<StateBundleSnapshot>,
        _: Delivery,
    ) -> Result<(), StateWorkerError> {
        *lock(&self.0) = Some(publication);
        Ok(())
    }
}

/// The production workers at millisecond intervals over `process`.
fn spawn_play(
    process: ProcessHandle,
    calculation: impl StateCalculationBackend,
    latest: Arc<Latest>,
) -> StateWorkerHandle {
    let synchronization = Arc::new(Mutex::new(ReaderSynchronization::default()));
    let (_, key_overlay) = watch::channel(false);
    let (_, intervals) = watch::channel(PollIntervals {
        regular: Duration::from_millis(2),
        precise: Duration::from_millis(1),
        subscription: None,
    });
    spawn_state_worker(
        SourceRegularReader::new(
            ClientType::Stable,
            StableMemory::new(process.clone(), PATTERNS),
            synchronization.clone(),
        ),
        SourcePreciseReader::new(StableMemory::new(process, PATTERNS), key_overlay),
        StateBundle::new_with_root(ClientType::Stable, 7, "/osu", Arc::new(calculation)),
        latest,
        ReadContext {
            reset_epoch: 0,
            status: GameState::Menu.value() as i64,
            play_time: 0.0,
            ..context(ClientType::Stable)
        },
        RegularCapturePlan::default(),
        intervals,
        synchronization,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn judgement_counts_keep_updating_while_the_mania_scroll_speed_scan_runs() {
    let game = Game::playing();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let scans = Arc::new(GatedScan {
        started: AtomicBool::new(false),
        gate: gate.clone(),
    });
    let process =
        ProcessHandle::with_scan_backend(game.clone(), ProcessBitness::X86, scans.clone());
    let latest = Arc::new(Latest::default());
    let worker = spawn_play(process, LoadedMap, latest.clone());
    // Declared after the worker so a failing assertion releases the scan before the join.
    let open_gate = OpenGateOnDrop(gate);

    wait_until(|| scans.started.load(Ordering::Acquire)).await;
    game.judge(5);
    wait_until(|| latest.is(|state| state.precise.hit_errors.all.len() == 5)).await;
    wait_until(|| latest.is(|state| state.regular.gameplay.statistics.perfect == 5)).await;

    drop(open_gate);
    wait_until(|| latest.is(|state| state.regular.settings.values["mania"]["scrollSpeed"] == 28.0))
        .await;
    timeout(Duration::from_secs(2), worker.shutdown())
        .await
        .expect("shutdown timed out")
        .expect("clean shutdown");
}

/// Fails while the map cannot be read, then loads it.
struct UnreadableMap(Arc<AtomicBool>);

impl StateCalculationBackend for UnreadableMap {
    fn calculate(&self, request: StateCalculationRequest) -> StateCalculationFuture {
        if self.0.load(Ordering::Acquire) {
            return LoadedMap.calculate(request);
        }
        Box::pin(async {
            Err(StateWorkerError::Transition(
                "beatmap exceeds the supported object or timestamp budget".into(),
            ))
        })
    }
}

/// One regular capture and its reduction at a time, without worker threads or clocks.
struct Lane {
    game: Arc<Game>,
    reader: SourceRegularReader<StableMemory>,
    bundle: StateBundle,
    plan: RegularCapturePlan,
    sequence: u64,
}

impl Lane {
    fn new(mode: i32, calculation: impl StateCalculationBackend) -> Self {
        let game = Game::playing();
        game.i32(SCORE + 0x64, mode);
        game.i32(CLOCK, 0);
        let process = ProcessHandle::new(game.clone(), ProcessBitness::X86);
        Self {
            reader: SourceRegularReader::new(
                ClientType::Stable,
                StableMemory::new(process, PATTERNS),
                Arc::new(Mutex::new(ReaderSynchronization::default())),
            ),
            bundle: StateBundle::new_with_root(
                ClientType::Stable,
                7,
                "/osu",
                Arc::new(calculation),
            ),
            plan: RegularCapturePlan::default(),
            sequence: 0,
            game,
        }
    }

    /// Selects another map; the synthetic client changes only its checksum.
    fn select(&self, checksum: &str) {
        self.game.string(CHECKSUM, checksum);
    }

    async fn at(&mut self, clock: i32) -> Arc<StateBundleSnapshot> {
        self.game.i32(CLOCK, clock);
        self.sequence += 1;
        let snapshot = self
            .reader
            .capture_regular(&RegularCaptureRequest {
                context: RegularCaptureContext::new(ClientType::Stable, 7, 0, self.sequence),
                plan: self.plan.clone(),
            })
            .expect("capture");
        let committed = self.bundle.apply_regular(snapshot).await.expect("reduce");
        self.plan = committed.next_capture;
        committed.publication
    }
}

fn judged(state: &Arc<StateBundleSnapshot>) -> [i64; 4] {
    let play = &state.regular.gameplay;
    [
        play.statistics.great,
        play.statistics.miss,
        play.combo,
        play.max_combo,
    ]
}

#[tokio::test]
async fn an_unreadable_map_never_hides_the_score_of_a_play_or_its_retry() {
    for mode in 0..4 {
        let mut lane = Lane::new(mode, UnreadableMap(Arc::default()));
        for clock in [0, -2_000, -2_000, -1_990, -20, 5, 15] {
            assert_eq!(judged(&lane.at(clock).await), [0; 4], "mode {mode}");
        }
        // Misses alone leave no hit error behind, and catch never records one.
        lane.game.score([0, 0, 0, 0, 0, 2, 0], 0, 0.0);
        assert_eq!(judged(&lane.at(900).await), [0, 2, 0, 0], "mode {mode}");
        lane.game.score([3, 40, 1, 7, 2, 2, 12], 4_321, 91.25);
        let state = lane.at(9_000).await;
        assert_eq!(judged(&state), [40, 2, 12, 12], "mode {mode}");
        assert_eq!(state.regular.gameplay.mode, i64::from(mode));
        assert_eq!(state.regular.gameplay.score, 4_321.0);
        assert_eq!(state.regular.gameplay.accuracy, 91.25);
        // A paused clock, a small step back, and a replay seek keep the score.
        for clock in [9_000, 8_996, 400] {
            assert_eq!(judged(&lane.at(clock).await), [40, 2, 12, 12]);
        }

        // Retry: the client's map load counts through the new score before play starts.
        lane.game.score([0, 0, 0, 2_565, 0, 0, 2_565], 0, 100.0);
        for clock in [0, -2_000, 0, -2_000] {
            let state = lane.at(clock).await;
            assert_eq!(judged(&state), [0; 4], "mode {mode}");
            assert_eq!(state.regular.gameplay.statistics.perfect, 0);
        }
        lane.game.score([0; 7], 0, 100.0);
        for clock in [-10, 6, 16] {
            assert_eq!(judged(&lane.at(clock).await), [0; 4], "mode {mode}");
        }
        lane.game.score([0, 1, 0, 0, 0, 0, 1], 300, 100.0);
        assert_eq!(judged(&lane.at(120).await), [1, 0, 1, 1], "mode {mode}");
    }
}

#[tokio::test]
async fn a_map_that_loads_mid_play_keeps_the_running_score() {
    let readable = Arc::new(AtomicBool::new(false));
    let mut lane = Lane::new(3, UnreadableMap(readable.clone()));
    for clock in [0, 10, 20] {
        lane.at(clock).await;
    }
    lane.game.score([0, 5, 0, 30, 0, 1, 9], 100, 99.0);
    assert_eq!(judged(&lane.at(30_000).await), [5, 1, 9, 9]);
    readable.store(true, Ordering::Release);
    for clock in [30_100, 30_200] {
        let state = lane.at(clock).await;
        assert_eq!(state.regular.beatmap.first_object_time, Some(0));
        assert_eq!(judged(&state), [5, 1, 9, 9]);
    }
}

#[tokio::test]
async fn counts_the_client_runs_through_while_loading_are_never_published() {
    // The first note is at 0, so the load-time clock of 0 already lies past its start.
    let mut lane = Lane::new(3, LoadedMap);
    lane.at(79_927).await;
    for (clock, count) in [
        (79_927, 0),
        (0, 36),
        (-1_770, 2_565),
        (0, 2_557),
        (-1_770, 0),
    ] {
        lane.game.score([0, 0, 0, count, 0, 0, count], 0, 100.0);
        let play = &lane.at(clock).await.regular.gameplay;
        assert_eq!((play.statistics.perfect, play.combo), (0, 0), "{clock}");
    }
}

#[tokio::test]
async fn attaching_to_a_paused_play_shows_its_judged_score() {
    let mut lane = Lane::new(3, UnreadableMap(Arc::default()));
    lane.game.judge(5);
    lane.at(34_000).await;
    let state = lane.at(34_000).await;
    assert_eq!(state.regular.gameplay.statistics.perfect, 5);
}

/// Finishes one calculation per permit. Its values name the map and score they were made from.
#[derive(Clone)]
struct SlowMap {
    permits: Arc<tokio::sync::Semaphore>,
    started: Arc<Mutex<Vec<String>>>,
    running: Arc<AtomicUsize>,
}

impl SlowMap {
    fn new(permits: usize) -> Self {
        Self {
            permits: Arc::new(tokio::sync::Semaphore::new(permits)),
            started: Arc::default(),
            running: Arc::default(),
        }
    }

    fn started(&self) -> Vec<String> {
        lock(&self.started).clone()
    }

    /// Lets one calculation end and waits until it has.
    async fn finish_one(&self) {
        let running = self.running.load(Ordering::Acquire);
        assert_eq!(running, 1, "one calculation at a time");
        self.permits.add_permits(1);
    }
}

fn full_pp(checksum: &str) -> f64 {
    f64::from(checksum.as_bytes()[0])
}

impl StateCalculationBackend for SlowMap {
    fn calculate(&self, request: StateCalculationRequest) -> StateCalculationFuture {
        lock(&self.started).push(request.key.checksum.clone());
        assert_eq!(self.running.fetch_add(1, Ordering::AcqRel), 0);
        let (permits, running) = (self.permits.clone(), self.running.clone());
        Box::pin(async move {
            permits.acquire().await.expect("open").forget();
            running.fetch_sub(1, Ordering::AcqRel);
            let combo = request.gameplay.as_ref().map_or(0, |score| score.combo);
            Ok(StateCalculationResult {
                beatmap: Some(BeatmapCalculationUpdate {
                    first_object_time: Some(0),
                    full_pp: full_pp(&request.key.checksum),
                    ..BeatmapCalculationUpdate::default()
                }),
                gameplay: Some(ProgressiveAttributes {
                    pp: combo as f64,
                    ..ProgressiveAttributes::default()
                }),
                result: None,
                key: request.key,
            })
        })
    }
}

/// The map values in a publication: the map they belong to, its pp, and the live pp.
fn map_values(state: &Arc<StateBundleSnapshot>) -> (Option<&str>, f64, Option<f64>) {
    let map = &state.regular.beatmap;
    (
        map.checksum.as_deref(),
        map.full_pp,
        map.attributes.map(|live| live.pp),
    )
}

const NO_MAP_VALUES: (Option<&str>, f64, Option<f64>) = (None, 0.0, None);

#[tokio::test]
async fn game_values_publish_while_the_map_is_still_calculating() {
    for mode in 0..4 {
        let slow = SlowMap::new(0);
        let mut lane = Lane::new(mode, slow.clone());
        for clock in [0, 10, 20] {
            lane.at(clock).await;
        }
        lane.game.score([3, 40, 1, 7, 2, 2, 12], 4_321, 91.25);
        for clock in [9_000, 9_100, 9_200] {
            let state = lane.at(clock).await;
            assert_eq!(judged(&state), [40, 2, 12, 12], "mode {mode}");
            let regular = &state.regular;
            assert_eq!(regular.gameplay.mode, i64::from(mode));
            assert_eq!(regular.gameplay.score, 4_321.0);
            assert_eq!(regular.gameplay.accuracy, 91.25);
            assert_eq!(regular.global.play_time, f64::from(clock));
            assert_eq!(regular.global.status, GameState::Play.value() as i64);
            assert_eq!(map_values(&state), NO_MAP_VALUES);
        }
        assert_eq!(slow.started().len(), 1, "mode {mode}");

        // The first calculation was for the previous state when the mode was still unknown;
        // the one for this play follows it.
        slow.permits.add_permits(1_000);
        let state = lane.at(9_300).await;
        assert_eq!(judged(&state), [40, 2, 12, 12], "mode {mode}");
        assert_eq!(map_values(&state).2, Some(12.0), "mode {mode}");
    }
}

#[tokio::test]
async fn a_new_map_never_shows_the_values_of_an_older_one() {
    let slow = SlowMap::new(1_000);
    let mut lane = Lane::new(3, slow.clone());
    let (a, b, c) = ("a".repeat(32), "b".repeat(32), "c".repeat(32));
    lane.select(&a);
    for clock in [0, 10, 20] {
        lane.at(clock).await;
    }
    assert_eq!(map_values(&lane.at(30).await).1, full_pp(&a));
    let settled = slow.started().len();
    slow.permits.forget_permits(usize::MAX);

    lane.select(&b);
    for clock in [40, 50] {
        let state = lane.at(clock).await;
        assert_eq!(state.regular.menu.checksum.as_ref(), Some(&b));
        assert_eq!(map_values(&state), NO_MAP_VALUES);
    }
    // Two further changes queue nothing behind the calculation that is running.
    lane.select(&a);
    assert_eq!(map_values(&lane.at(60).await), NO_MAP_VALUES);
    lane.select(&c);
    assert_eq!(map_values(&lane.at(70).await), NO_MAP_VALUES);
    assert_eq!(slow.started()[settled..], std::slice::from_ref(&b)[..]);

    // The late result for the second map is dropped, and only the newest map starts.
    slow.finish_one().await;
    let state = lane.at(80).await;
    assert_eq!(state.regular.menu.checksum.as_ref(), Some(&c));
    assert_eq!(map_values(&state), NO_MAP_VALUES);
    assert_eq!(slow.started()[settled..], [b, c.clone()]);
    slow.finish_one().await;
    assert_eq!(
        map_values(&lane.at(90).await),
        (Some(c.as_str()), full_pp(&c), Some(0.0))
    );
}

#[tokio::test]
async fn a_late_result_never_reaches_the_retry_that_followed_it() {
    let slow = SlowMap::new(1_000);
    let mut lane = Lane::new(3, slow.clone());
    for clock in [0, 10, 20] {
        lane.at(clock).await;
    }
    slow.permits.forget_permits(usize::MAX);
    lane.game.score([0, 500, 0, 0, 0, 0, 500], 500, 100.0);
    lane.at(30_000).await;
    // The map itself is unchanged, so its values stay while the retry's pp is pending.
    lane.game.score([0; 7], 0, 100.0);
    let state = lane.at(-2_000).await;
    assert_eq!((judged(&state), map_values(&state).2), ([0; 4], None));
    slow.finish_one().await;
    let state = lane.at(10).await;
    assert_ne!(map_values(&state).1, 0.0);
    assert_eq!(map_values(&state).2, None, "the old play had 500 pp");
}

#[tokio::test]
async fn calculations_slower_than_every_tick_still_reach_the_running_play() {
    let slow = SlowMap::new(1_000);
    let mut lane = Lane::new(3, slow.clone());
    for clock in [0, 10, 20] {
        lane.at(clock).await;
    }
    slow.permits.forget_permits(usize::MAX);
    lane.game.score([0, 100, 0, 0, 0, 0, 100], 100, 100.0);
    lane.at(1_000).await;
    for combo in [200, 300, 400] {
        lane.game.score([0, combo, 0, 0, 0, 0, combo], 0, 100.0);
        slow.finish_one().await;
        let state = lane.at(i32::from(combo) * 10).await;
        assert_eq!(state.regular.gameplay.combo, i64::from(combo));
        // pp follows from the tick before.
        assert_eq!(map_values(&state).2, Some(f64::from(combo - 100)));
    }
}

#[tokio::test]
async fn a_map_that_cannot_be_calculated_does_not_keep_the_previous_values() {
    let readable = Arc::new(AtomicBool::new(true));
    let mut lane = Lane::new(3, UnreadableMap(readable.clone()));
    lane.at(0).await;
    assert!(lane.at(10).await.regular.beatmap.checksum.is_some());
    readable.store(false, Ordering::Release);
    lane.select(&"b".repeat(32));
    assert_eq!(map_values(&lane.at(20).await), NO_MAP_VALUES);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_lanes_and_shutdown_ignore_a_calculation_that_never_ends() {
    let game = Game::playing();
    let latest = Arc::new(Latest::default());
    let slow = SlowMap::new(0);
    let worker = spawn_play(
        ProcessHandle::new(game.clone(), ProcessBitness::X86),
        slow.clone(),
        latest.clone(),
    );
    wait_until(|| !slow.started().is_empty()).await;
    for count in [5, 9] {
        game.judge(count);
        wait_until(|| {
            latest.is(|state| {
                state.precise.hit_errors.all.len() == count as usize
                    && state.regular.gameplay.statistics.perfect == i64::from(count)
            })
        })
        .await;
    }
    assert_eq!(slow.started().len(), 1);
    timeout(Duration::from_secs(2), worker.shutdown())
        .await
        .expect("shutdown waited for the calculation")
        .expect("clean shutdown");
}
