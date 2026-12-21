//! The production stable reader and reducer over a synthetic mania play.
use super::*;
use vosu_osu_reader::memory::stable::{StableMemory, StablePatterns};
use vosu_osu_reader::process::{ProcessHandle, ScanBackend};
use vosu_plugin_api::memory::{
    BatchScanResult, MemoryError, MemoryRegion, Pattern, ProcessBitness, ProcessMemory, ReadRequest,
};

const COUNTS: usize = 0x1888;
const ERROR_LIST: usize = 0x19a0;
const ERRORS: usize = 0x1a00;
const SPEED_CODE: usize = 0x2300;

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
        let (checksum, filename, folder, empty) = (0x2000, 0x2080, 0x2100, 0x2180);
        game.string(checksum, "0123456789abcdef0123456789abcdef");
        game.string(filename, "map.osu");
        game.string(folder, "folder");
        for (holder, target) in [
            (0xb00, 0x1200),
            (0x305, 0x1210),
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
            (0x1738, 0x1800),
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
        game.i32(0x1210, 5_000);
        game.i32(0x1864, 3);
        game.i32(0x1b10, 3);
        game.i32(0x2310, 28);
        game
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
    fn calculate<'a>(&'a self, request: StateCalculationRequest) -> StateCalculationFuture<'a> {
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
    let patterns = StablePatterns {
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
    let latest = Arc::new(Latest::default());
    let synchronization = Arc::new(Mutex::new(ReaderSynchronization::default()));
    let (_key_overlay, key_overlay) = watch::channel(false);
    let (_intervals, intervals) = watch::channel(PollIntervals {
        regular: Duration::from_millis(2),
        precise: Duration::from_millis(1),
        subscription: None,
    });
    let worker = spawn_state_worker(
        SourceRegularReader::new(
            ClientType::Stable,
            StableMemory::new(process.clone(), patterns),
            synchronization.clone(),
        ),
        SourcePreciseReader::new(StableMemory::new(process, patterns), key_overlay),
        StateBundle::new_with_root(ClientType::Stable, 7, "/osu", Arc::new(LoadedMap)),
        latest.clone(),
        ReadContext {
            reset_epoch: 0,
            status: GameState::Menu.value() as i64,
            play_time: 0.0,
            ..context(ClientType::Stable)
        },
        RegularCapturePlan::default(),
        intervals,
        synchronization,
    );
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
