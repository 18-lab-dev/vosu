//! D17: reader decoding through PlanProcessMemory, public core executor and SDK interception.
//! Includes native, flat executor+SDK, Windows full-PluginHost routing, and the M5 X1
//! `_process` cases: the same captures from a real `vosu plugin-host` child
//! (`support/plan_process.rs`; build `--example brokered_reads_plugin` first).
use criterion::{Criterion, criterion_group, criterion_main};
use std::{
    ffi::c_void,
    hint::black_box,
    sync::{Arc, Mutex},
    time::Duration,
};
use vosu_core::plugin::{ModuleResolver, execute_sync_into};
use vosu_osu::memory::PlanProcessMemory;
use vosu_osu_reader::{
    memory::{LazerMemory, LazerPattern, MemoryReader, StableMemory, lazer_offsets::LazerOffsets},
    process::{ProcessHandle, ScanBackend},
};
use vosu_plugin_api::memory::{
    BatchScanResult, MemoryError, MemoryRegion, Pattern, ProcessBitness, ProcessMemory, ReadRequest,
};
use vosu_plugin_api::{
    HostServices, Init, Message, Plugin, PluginError, VtableHostServices, vosu_bytes,
    vosu_host_services, vosu_message, vosu_opcode, vosu_status,
};
#[path = "support/lazer_fixture.rs"]
mod lazer_fixture;
#[path = "support/plan_costs.rs"]
mod plan_costs;
#[path = "support/plan_floor.rs"]
mod plan_floor;
#[path = "support/plan_process.rs"]
mod plan_process;
#[path = "support/plan_process_cases.rs"]
#[expect(
    dead_code,
    reason = "shared with the production bench plugin, which parses case names"
)]
mod plan_process_cases;
#[path = "support/plan_trace.rs"]
mod plan_trace;
#[path = "support/production/mod.rs"]
#[expect(
    dead_code,
    reason = "shared with brokered_reads_bench, whose sessions stop and detach per variant"
)]
mod production;
#[cfg(windows)]
#[path = "../examples/live_reader_bench/plan.rs"]
#[expect(
    dead_code,
    reason = "shares the live reader example's attachment; its bus publication helpers serve only that example"
)]
mod routed;
#[path = "support/stable_fixture.rs"]
mod stable_fixture;
use stable_fixture::patterns;
struct SliceMemory(Vec<u8>);
#[cfg(windows)]
fn native_fixture() -> &'static vosu_sys::process::WindowsProcessMemory {
    static PROCESS: std::sync::LazyLock<vosu_sys::process::WindowsProcessMemory> =
        std::sync::LazyLock::new(|| {
            vosu_sys::process::WindowsProcessMemory::open(std::process::id()).unwrap()
        });
    &PROCESS
}
impl ProcessMemory for SliceMemory {
    fn read_exact(&self, address: usize, dst: &mut [u8]) -> Result<(), MemoryError> {
        let source = address
            .checked_add(dst.len())
            .and_then(|end| self.0.get(address..end))
            .ok_or_else(|| MemoryError::Backend {
                operation: "bench",
                message: "outside fixture".into(),
            })?;
        #[cfg(not(windows))]
        dst.copy_from_slice(source);
        #[cfg(windows)]
        native_fixture().read_exact(source.as_ptr() as usize, dst)?;
        Ok(())
    }
    fn read_many(&self, reads: &mut [ReadRequest<'_>]) -> Result<(), MemoryError> {
        #[cfg(not(windows))]
        {
            for read in reads {
                self.read_exact(read.address, read.dst)?;
            }
            Ok(())
        }
        #[cfg(windows)]
        {
            for read in reads.iter() {
                if read
                    .address
                    .checked_add(read.dst.len())
                    .is_none_or(|end| end > self.0.len())
                {
                    return Err(MemoryError::Backend {
                        operation: "bench",
                        message: "outside fixture".into(),
                    });
                }
            }
            let base = self.0.as_ptr() as usize;
            for read in reads.iter_mut() {
                read.address += base;
            }
            let result = native_fixture().read_many(reads);
            for read in reads.iter_mut() {
                read.address -= base;
            }
            result
        }
    }
    fn readable_regions(&self) -> Result<Vec<MemoryRegion>, MemoryError> {
        Ok(vec![MemoryRegion {
            address: 0,
            size: self.0.len(),
        }])
    }
    fn reads_pin_process_identity(&self) -> bool {
        cfg!(windows)
    }
}
struct Modules;
impl ModuleResolver for Modules {
    fn resolve(&self, _: &str) -> Option<u64> {
        None
    }
}
struct Intercept;
impl Plugin for Intercept {
    fn create(_: VtableHostServices, _: Init) -> Result<Self, PluginError> {
        Ok(Self)
    }
    fn on_message(&mut self, _: Message, _: u64) -> Result<(), PluginError> {
        panic!("SYNC must be intercepted")
    }
}
unsafe extern "C" fn noop(_: *mut c_void, _: *const vosu_message) -> u32 {
    vosu_status::VOSU_OK as u32
}
struct ExecutorHost {
    context: *mut c_void,
    vtable: vosu_plugin_api::vosu_plugin_vtable,
    memory: Arc<dyn ProcessMemory>,
    bitness: ProcessBitness,
    output: Mutex<Vec<u8>>,
}
// SAFETY: the SDK permits synchronous result interception from any submitting thread;
// context lives until Drop, and output is serialized. No user callback is dispatched.
unsafe impl Send for ExecutorHost {}
// SAFETY: same invariants as Send; the generated SDK owns synchronization of interception.
unsafe impl Sync for ExecutorHost {}
impl ExecutorHost {
    fn new(bitness: ProcessBitness) -> Self {
        Self::with_memory(
            bitness,
            Arc::new(SliceMemory(if bitness == ProcessBitness::X86 {
                stable_fixture::bytes()
            } else {
                vec![0; 64 * 1024]
            })),
        )
    }
    fn with_memory(bitness: ProcessBitness, memory: Arc<dyn ProcessMemory>) -> Self {
        let vtable = vosu_plugin_internal::vtable_for::<Intercept>();
        static HOST: vosu_host_services = vosu_host_services {
            struct_size: size_of::<vosu_host_services>() as u32,
            abi_version: vosu_plugin_api::VOSU_PLUGIN_ABI_MAJOR,
            send: Some(noop),
        };
        let init = vosu_plugin_api::encode(&Init {
            plugin_id: "vosu.bench.plan".into(),
            settings: vosu_plugin_api::CborValue::Null,
            data_dir: std::env::temp_dir(),
        })
        .unwrap();
        // SAFETY: matching generated create function, valid host and init buffers for this call.
        let context = unsafe {
            vtable.create.unwrap()(
                &HOST,
                std::ptr::null_mut(),
                vosu_bytes {
                    data: init.as_ptr(),
                    len: init.len() as u32,
                },
            )
        };
        assert!(!context.is_null());
        Self {
            context,
            vtable,
            memory,
            bitness,
            output: Mutex::new(Vec::new()),
        }
    }
}
impl HostServices for ExecutorHost {
    fn send(&self, _: &Message, _: u64) -> vosu_status {
        panic!("bench uses flat submissions only")
    }
    fn send_flat(
        &self,
        opcode: vosu_opcode,
        flags: u32,
        correlation_id: u64,
        payload: &[u8],
    ) -> vosu_status {
        assert_eq!(opcode, vosu_opcode::VOSU_OP_READ_PLAN_SUBMIT);
        let mut output = self.output.lock().unwrap();
        execute_sync_into(
            payload,
            flags,
            self.memory.as_ref(),
            self.bitness,
            &Modules,
            Duration::from_secs(1),
            &mut output,
        )
        .unwrap();
        let message = vosu_message {
            opcode: vosu_opcode::VOSU_OP_READ_PLAN_RESULT as u32,
            flags: 0,
            correlation_id,
            payload: vosu_bytes {
                data: output.as_ptr(),
                len: output.len() as u32,
            },
        };
        // SAFETY: matching live context, complete flat result, output held through dispatch;
        // SYNC interception does not invoke plugin code or re-enter this host.
        vosu_status::try_from(unsafe { self.vtable.dispatch.unwrap()(self.context, &message) })
            .unwrap()
    }
}
impl Drop for ExecutorHost {
    fn drop(&mut self) {
        // SAFETY: this is the sole owner of the context from matching create; all calls finished.
        unsafe { self.vtable.destroy.unwrap()(self.context) };
    }
}

// Raw zero-fixture captures can retry signature resolution. Keep that region
// walk identical to hot_paths; this bench isolates read-plan, not scan-broker cost.
#[path = "support/region_walk_scans.rs"]
mod region_walk_scans;
struct FixtureScan(ProcessHandle);
impl ScanBackend for FixtureScan {
    fn scan_all(&self, pattern: &Pattern) -> Result<Vec<usize>, MemoryError> {
        self.0.scan_all(pattern)
    }
    fn scan_batch(&self, patterns: &[Pattern]) -> Result<Vec<BatchScanResult>, MemoryError> {
        self.0.scan_batch(patterns)
    }
}
fn counted_process(bitness: ProcessBitness) -> (ProcessHandle, Arc<std::sync::atomic::AtomicU64>) {
    let memory = PlanProcessMemory::new(ExecutorHost::new(bitness), 1, 910_600_102, bitness);
    let counter = memory.plan_counter();
    (
        ProcessHandle::with_scan_backend(
            Arc::new(memory),
            bitness,
            Arc::new(FixtureScan(region_walk_scans::scanning_handle(
                Arc::new(SliceMemory(vec![0; 64 * 1024])),
                bitness,
            ))),
        ),
        counter,
    )
}
fn process(bitness: ProcessBitness) -> ProcessHandle {
    counted_process(bitness).0
}
struct Sequential(ProcessHandle);
impl ProcessMemory for Sequential {
    fn read_exact(&self, address: usize, dst: &mut [u8]) -> Result<(), MemoryError> {
        self.0.read_exact(address, dst)
    }
    fn read_many(&self, reads: &mut [ReadRequest<'_>]) -> Result<(), MemoryError> {
        self.0.read_many(reads)
    }
    fn readable_regions(&self) -> Result<Vec<MemoryRegion>, MemoryError> {
        self.0.readable_regions()
    }
}
fn populated_lazer(plan: bool) -> (LazerMemory, vosu_osu_reader::memory::ReaderSynchronization) {
    let offsets = Arc::new(LazerOffsets::embedded().unwrap());
    let fixture = Arc::new(lazer_fixture::Fixture::active_lazer(&offsets));
    let synchronization = vosu_osu_reader::memory::ReaderSynchronization {
        game_base: Some(fixture.game_base),
        current_screen: Some(fixture.player),
    };
    let backend: Arc<dyn ProcessMemory> = if plan {
        Arc::new(PlanProcessMemory::new(
            ExecutorHost::with_memory(ProcessBitness::X64, fixture),
            1,
            910_600_103,
            ProcessBitness::X64,
        ))
    } else {
        fixture
    };
    (
        LazerMemory::new(
            ProcessHandle::new(backend, ProcessBitness::X64),
            offsets,
            LazerPattern::source_default(),
        ),
        synchronization,
    )
}

fn populated_precise(
    reader: &mut LazerMemory,
    synchronization: vosu_osu_reader::memory::ReaderSynchronization,
) {
    use vosu_osu_reader::memory::SynchronizedMemoryReader;
    reader.synchronize_precise(synchronization, 3);
    let global = reader.global_precise().unwrap();
    let keys = reader.key_overlay(3).unwrap();
    let errors = reader.hit_errors(0).unwrap();
    match (&global, &keys, &errors) {
        (
            vosu_plugin_api::memory::ReadStatus::Ready(global),
            vosu_plugin_api::memory::ReadStatus::Ready(keys),
            vosu_plugin_api::memory::ReadStatus::Ready(errors),
        ) => {
            assert_eq!(global.time, 322.0);
            assert_eq!(keys.len(), 18);
            assert_eq!(errors.index, 0);
        }
        _ => panic!("populated lazer precise fixture must be ready"),
    }
    black_box((global, keys, errors));
}

fn bench(c: &mut Criterion) {
    let (mut active_native, native_sync) = populated_lazer(false);
    let (mut active_plan, plan_sync) = populated_lazer(true);
    populated_precise(&mut active_native, native_sync);
    populated_precise(&mut active_plan, plan_sync);
    plan_trace::capture();
    #[cfg(windows)]
    let (_routed_fixture, routed_attachment, mut active_routed, routed_sync) = {
        let offsets = Arc::new(LazerOffsets::embedded().unwrap());
        let fixture = lazer_fixture::Fixture::active_lazer(&offsets);
        let synchronization = vosu_osu_reader::memory::ReaderSynchronization {
            game_base: Some(fixture.game_base),
            current_screen: Some(fixture.player),
        };
        let attachment = routed::Attachment::new(
            routed::native_record(std::process::id()).unwrap(),
            "vosu.bench.routed-precise",
        )
        .unwrap();
        let mut reader = LazerMemory::new(
            attachment.process.clone(),
            offsets,
            LazerPattern::source_default(),
        );
        populated_precise(&mut reader, synchronization);
        assert!(
            attachment
                .submissions
                .load(std::sync::atomic::Ordering::Relaxed)
                > 1
        );
        (fixture, attachment, reader, synchronization)
    };
    let mut stable = StableMemory::new(process(ProcessBitness::X86), patterns());
    let mut lazer = LazerMemory::new(
        process(ProcessBitness::X64),
        Arc::new(LazerOffsets::embedded().unwrap()),
        LazerPattern::source_default(),
    );
    lazer.set_resolved_state(0x1000, 0x2000);
    // Assert successful, non-default decoding before measuring either transport.
    // Like the plan handles' `FixtureScan`, native handles scan through core's
    // region walk over their own memory (M5 R1: a reader handle never scans
    // on its own), so a zero-fixture capture fails identically in both.
    let native = |bitness| {
        region_walk_scans::scanning_handle(
            Arc::new(SliceMemory(if bitness == ProcessBitness::X86 {
                stable_fixture::bytes()
            } else {
                vec![0; 64 * 1024]
            })),
            bitness,
        )
    };
    let mut native_stable = StableMemory::new(native(ProcessBitness::X86), patterns());
    stable_fixture::assert_capture(&mut stable);
    stable_fixture::assert_capture(&mut native_stable);
    assert_eq!(
        format!("{:?}", stable_fixture::capture(&mut stable)),
        format!("{:?}", stable_fixture::capture(&mut native_stable)),
    );
    let mut native_lazer = LazerMemory::new(
        native(ProcessBitness::X64),
        Arc::new(LazerOffsets::embedded().unwrap()),
        LazerPattern::source_default(),
    );
    native_lazer.set_resolved_state(0x1000, 0x2000);
    assert_eq!(
        format!("{:?}", stable.global()),
        format!("{:?}", native_stable.global())
    );
    assert_eq!(
        format!("{:?}", stable.menu("")),
        format!("{:?}", native_stable.menu(""))
    );
    assert_eq!(
        format!(
            "{:?}",
            stable.gameplay(stable_fixture::PLAY_TIME, stable_fixture::FIRST_OBJECT_TIME)
        ),
        format!(
            "{:?}",
            native_stable.gameplay(stable_fixture::PLAY_TIME, stable_fixture::FIRST_OBJECT_TIME)
        )
    );
    assert_eq!(
        format!("{:?}", lazer.global()),
        format!("{:?}", native_lazer.global())
    );
    assert_eq!(
        format!("{:?}", lazer.menu("")),
        format!("{:?}", native_lazer.menu(""))
    );
    assert_eq!(
        format!("{:?}", lazer.gameplay(0.0, None)),
        format!("{:?}", native_lazer.gameplay(0.0, None))
    );
    let precise = stable.global_precise().unwrap();
    let native_precise = native_stable.global_precise().unwrap();
    assert_eq!(format!("{precise:?}"), format!("{native_precise:?}"));
    let vosu_plugin_api::memory::ReadStatus::Ready(value) = precise else {
        panic!("populated precise fixture must be ready");
    };
    assert_eq!(value.status, 3);
    assert_eq!(value.time, 0.0);
    let mut group = c.benchmark_group("plan_memory");
    for sequential in [true, false] {
        let (process, counter) = counted_process(ProcessBitness::X86);
        let process = if sequential {
            ProcessHandle::new(Arc::new(Sequential(process)), ProcessBitness::X86)
        } else {
            process
        };
        let mut reader = StableMemory::new(process, patterns());
        let before = counter.load(std::sync::atomic::Ordering::Relaxed);
        let _ = reader.global();
        let global = counter.load(std::sync::atomic::Ordering::Relaxed);
        let _ = reader.menu("");
        let menu = counter.load(std::sync::atomic::Ordering::Relaxed);
        let _ = reader.gameplay(stable_fixture::PLAY_TIME, stable_fixture::FIRST_OBJECT_TIME);
        let gameplay = counter.load(std::sync::atomic::Ordering::Relaxed);
        eprintln!(
            "sequential={sequential}: global={} menu={} gameplay={}",
            global - before,
            menu - global,
            gameplay - menu
        );
    }
    let floor = process(ProcessBitness::X86);
    group.bench_function("floor_one_op", |b| {
        b.iter(|| black_box(floor.read_u32(0).unwrap()))
    });
    let mut destinations = [[0; 4]; 18];
    group.bench_function("floor_eighteen_independent_ops", |b| {
        b.iter(|| {
            let mut requests = destinations.each_mut().map(|dst| ReadRequest::new(0, dst));
            floor.read_many(&mut requests).unwrap();
            black_box(&requests);
        })
    });
    let mut many_destinations = [[0; 4]; 56];
    group.bench_function("floor_fifty_six_independent_ops", |b| {
        b.iter(|| {
            let mut requests = many_destinations
                .each_mut()
                .map(|dst| ReadRequest::new(0, dst));
            floor.read_many(&mut requests).unwrap();
            black_box(&requests);
        })
    });
    let mut sequential_stable = StableMemory::new(
        ProcessHandle::new(
            Arc::new(Sequential(process(ProcessBitness::X86))),
            ProcessBitness::X86,
        ),
        patterns(),
    );
    group.bench_function("stable_precise_native", |b| {
        b.iter(|| black_box(native_stable.global_precise().unwrap()))
    });
    group.bench_function("stable_precise_plan", |b| {
        b.iter(|| black_box(stable.global_precise().unwrap()))
    });
    group.bench_function("stable_native", |b| {
        b.iter(|| {
            let _ = black_box(native_stable.global());
            let _ = black_box(native_stable.menu(""));
            let _ = black_box(
                native_stable
                    .gameplay(stable_fixture::PLAY_TIME, stable_fixture::FIRST_OBJECT_TIME),
            );
        })
    });
    group.bench_function("stable_unfused_plans", |b| {
        b.iter(|| {
            let _ = black_box(sequential_stable.global());
            let _ = black_box(sequential_stable.menu(""));
            let _ = black_box(
                sequential_stable
                    .gameplay(stable_fixture::PLAY_TIME, stable_fixture::FIRST_OBJECT_TIME),
            );
        })
    });
    group.bench_function("lazer_precise_native", |b| {
        b.iter(|| populated_precise(&mut active_native, native_sync))
    });
    group.bench_function("lazer_precise_plan", |b| {
        b.iter(|| populated_precise(&mut active_plan, plan_sync))
    });
    #[cfg(windows)]
    group.bench_function("lazer_precise_routed", |b| {
        b.iter(|| populated_precise(&mut active_routed, routed_sync))
    });
    #[cfg(windows)]
    black_box(&routed_attachment);
    group.bench_function("stable_regular_fields", |b| {
        b.iter(|| {
            let _ = black_box(stable.global());
            let _ = black_box(stable.menu(""));
            let _ = black_box(
                stable.gameplay(stable_fixture::PLAY_TIME, stable_fixture::FIRST_OBJECT_TIME),
            );
        })
    });
    group.bench_function("lazer_regular_fields", |b| {
        b.iter(|| {
            let _ = black_box(lazer.global());
            let _ = black_box(lazer.menu(""));
            let _ = black_box(lazer.gameplay(0.0, None));
        })
    });
    // Criterion calls the setup closure only for matching IDs. Share the
    // child if several process cases are selected, and skip all of its work
    // (including the parity captures) otherwise.
    use plan_process_cases::{self as cases, Case};
    let process_host = std::cell::OnceCell::new();
    let process = std::cell::OnceCell::new();
    for case in Case::ALL {
        group.bench_function(format!("{}_process", case.name()), |b| {
            let process = process.get_or_init(|| {
                let bundle = production::artifacts::Bundle::from_env();
                let host = process_host.get_or_init(|| {
                    production::ProductionHost::new(production::ProductionArtifacts::resolve(
                        bundle.as_ref(),
                    ))
                });
                let expected = [
                    (
                        Case::StablePrecise,
                        cases::digest(&cases::stable_precise(&mut stable).unwrap()),
                    ),
                    (
                        Case::LazerPrecise,
                        cases::digest(&cases::lazer_precise(&mut active_plan, plan_sync).unwrap()),
                    ),
                    (
                        Case::StableRegularFields,
                        cases::digest(&cases::stable_regular_fields(&mut stable)),
                    ),
                    (
                        Case::LazerRegularFields,
                        cases::digest(&cases::lazer_regular_fields(&mut lazer)),
                    ),
                ];
                plan_process::ProcessCases::start(host, &expected)
            });
            b.iter_custom(|iterations| process.batch(case, iterations))
        });
    }
    group.finish();
}
criterion_group!(benches, bench, plan_costs::bench, plan_floor::bench);
criterion_main!(benches);
