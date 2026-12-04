use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use libbpf_rs::{
    ErrorKind, Link, MapCore, MapFlags, MapHandle, Object, ObjectBuilder, RingBuffer,
    RingBufferBuilder,
};

use super::{
    CommHintMapOps, CommHints, EVENT_POLL_TIMEOUT, MAX_COMM_HINT_LEN, MAX_PENDING_EVENTS, Pid,
    ProcessCommFilter, ProcessEvent, ProcessEventKind, ProcessEventLoop, ProcessEventPoll,
    ProcessTrackingControl, diff_comm_hints,
};

const BPF_OBJECT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/process_events.bpf.o"));
const DROPPED_KEY: [u8; 4] = 0_u32.to_ne_bytes();
// Linux reserves this namespace inode as PROC_PID_INIT_INO.
const INITIAL_PID_NAMESPACE_INODE: u64 = 0xEFFF_FFFC;
// Linux UAPI capability bit positions required for BPF_PROG_TYPE_RAW_TRACEPOINT.
const CAP_SYS_ADMIN_BIT: u32 = 21;
const CAP_PERFMON_BIT: u32 = 38;
const CAP_BPF_BIT: u32 = 39;

// `{len: u8, bytes: [u8; MAX_COMM_HINT_LEN]}`, matching `struct comm_hint_key`
// in `bpf/process_events.bpf.c`: trailing bytes past `len` stay zero.
const COMM_HINT_KEY_LEN: usize = 1 + MAX_COMM_HINT_LEN;

pub(super) fn comm_hint_key(hint: &[u8]) -> [u8; COMM_HINT_KEY_LEN] {
    let mut key = [0_u8; COMM_HINT_KEY_LEN];
    key[0] = hint.len() as u8;
    key[1..1 + hint.len()].copy_from_slice(hint);
    key
}

/// One entry per possible hint length (index `len - 1`), matching
/// `comm_hint_len_slots` in `bpf/process_events.bpf.c`: slot `len - 1`
/// holds `len` when `hints` has at least one hint of that length, 0
/// otherwise. `CommHints::new` bounds every length to
/// `1..=MAX_COMM_HINT_LEN` (15), so every hint maps to a valid slot.
pub(super) fn length_slots<'a>(hints: impl Iterator<Item = &'a [u8]>) -> [u8; MAX_COMM_HINT_LEN] {
    let mut slots = [0_u8; MAX_COMM_HINT_LEN];
    for hint in hints {
        let len = hint.len();
        slots[len - 1] = len as u8;
    }
    slots
}

const EVENT_RECORD_SIZE: usize = 8;

fn parse_event(sample: &[u8]) -> Option<ProcessEvent> {
    if sample.len() != EVENT_RECORD_SIZE || sample[5..] != [0, 0, 0] {
        return None;
    }

    let tgid = u32::from_ne_bytes(sample[..4].try_into().ok()?);
    let kind = match sample[4] {
        1 => ProcessEventKind::Inspect,
        2 => ProcessEventKind::Exit,
        _ => return None,
    };
    Some(ProcessEvent { tgid, kind })
}

#[derive(Default)]
struct CallbackState {
    events: Vec<ProcessEvent>,
    observed: u64,
    malformed: u64,
    overflowed: bool,
}

impl CallbackState {
    fn record(&mut self, event: ProcessEvent) {
        self.observed = self.observed.saturating_add(1);
        if let Some(index) = self
            .events
            .iter()
            .position(|pending| pending.tgid == event.tgid)
        {
            self.overflowed |= self.events[index].kind != event.kind;
            self.events[index] = event;
        } else if self.events.len() < MAX_PENDING_EVENTS {
            self.events.push(event);
        } else {
            self.overflowed = true;
        }
    }
}

struct EbpfTrackingControl {
    tracked: MapHandle,
    shadow: Mutex<BTreeSet<Pid>>,
}

impl ProcessTrackingControl for EbpfTrackingControl {
    fn replace_tracked(&self, tracked: &BTreeSet<Pid>) -> io::Result<()> {
        if tracked.len() > MAX_PENDING_EVENTS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} tracked TGIDs exceed the bounded eBPF capacity of {MAX_PENDING_EVENTS}",
                    tracked.len()
                ),
            ));
        }

        let mut shadow = self
            .shadow
            .lock()
            .map_err(|_| io::Error::other("eBPF tracked-map shadow was poisoned"))?;
        while let Some(tgid) = shadow.difference(tracked).next().copied() {
            delete_if_present(&self.tracked, &tgid.to_ne_bytes(), "tracked TGID")?;
            shadow.remove(&tgid);
        }

        while let Some(tgid) = tracked.difference(&shadow).next().copied() {
            self.tracked
                .update(&tgid.to_ne_bytes(), &[1], MapFlags::ANY)
                .map_err(|error| {
                    io::Error::other(format!(
                        "cannot seed tracked TGID {tgid} in eBPF tracked map: {error}"
                    ))
                })?;
            shadow.insert(tgid);
        }
        Ok(())
    }
}

fn delete_if_present(map: &MapHandle, key: &[u8], label: &str) -> io::Result<()> {
    match map.delete(key) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io::Error::other(format!(
            "cannot delete eBPF {label}: {error}"
        ))),
    }
}

/// Live [`CommHints`] updates for the eBPF backend: diffs the requested set
/// against a shadow copy via [`diff_comm_hints`] and applies only the
/// add/remove delta to the `comm_hints` BPF map, mirroring
/// [`EbpfTrackingControl`]'s pattern for the `tracked` map (a
/// `BPF_MAP_TYPE_HASH` has no atomic bulk-replace). Also keeps
/// `comm_hint_len_slots` -- the per-length slot array `candidate_comm` in
/// `bpf/process_events.bpf.c` reads to skip lookups for unregistered
/// lengths -- in step with the diff.
struct EbpfCommFilter {
    comm_hints: MapHandle,
    comm_hint_len_slots: MapHandle,
    shadow: Mutex<BTreeSet<Vec<u8>>>,
}

struct BpfCommHintOps<'a> {
    map: &'a MapHandle,
}

impl CommHintMapOps for BpfCommHintOps<'_> {
    fn insert(&self, hint: &[u8]) -> io::Result<()> {
        self.map
            .update(&comm_hint_key(hint), &[1], MapFlags::ANY)
            .map_err(|error| {
                io::Error::other(format!(
                    "cannot seed comm hint in eBPF comm_hints map: {error}"
                ))
            })
    }

    fn remove(&self, hint: &[u8]) -> io::Result<()> {
        delete_if_present(self.map, &comm_hint_key(hint), "comm hint")
    }
}

impl EbpfCommFilter {
    fn update_length_slots(&self, slots: &[u8; MAX_COMM_HINT_LEN]) -> io::Result<()> {
        for (index, slot) in slots.iter().enumerate() {
            self.comm_hint_len_slots
                .update(&(index as u32).to_ne_bytes(), &[*slot], MapFlags::ANY)
                .map_err(|error| {
                    io::Error::other(format!(
                        "cannot update eBPF comm_hint_len_slots map: {error}"
                    ))
                })?;
        }
        Ok(())
    }
}

impl ProcessCommFilter for EbpfCommFilter {
    fn set_comm_hints(&self, hints: &CommHints) -> io::Result<()> {
        let mut shadow = self
            .shadow
            .lock()
            .map_err(|_| io::Error::other("eBPF comm-hints shadow was poisoned"))?;

        // Widen comm_hint_len_slots to the union of the current and target
        // length sets before touching comm_hints, so every length that is
        // still (or about to become) present stays probed for the whole
        // diff below; only once the diff fully lands do we narrow it to
        // exactly the target lengths.
        let union_slots = length_slots(shadow.iter().map(Vec::as_slice).chain(hints.iter()));
        self.update_length_slots(&union_slots)?;

        diff_comm_hints(
            &mut shadow,
            hints,
            &BpfCommHintOps {
                map: &self.comm_hints,
            },
        )?;

        let final_slots = length_slots(shadow.iter().map(Vec::as_slice));
        self.update_length_slots(&final_slots)
    }
}

struct EbpfProcessEvents {
    // The links detach before the object closes because fields drop in declaration order.
    _links: [Link; 4],
    ring: RingBuffer<'static>,
    _object: Object,
    callback: Arc<Mutex<CallbackState>>,
    dropped: u64,
}

impl ProcessEventLoop for EbpfProcessEvents {
    fn poll(
        &mut self,
        timeout: Option<Duration>,
        events: &mut Vec<ProcessEvent>,
    ) -> io::Result<ProcessEventPoll> {
        let mut timeout = timeout
            .unwrap_or(EVENT_POLL_TIMEOUT)
            .min(Duration::from_millis(i32::MAX as u64));
        let started = Instant::now();
        let result = loop {
            let result = self.ring.poll_raw(timeout);
            if result != -libc::EINTR {
                break result;
            }
            timeout = timeout.saturating_sub(started.elapsed());
            if timeout.is_zero() {
                break 0;
            }
        };
        if result < 0 {
            return Err(io::Error::other(format!(
                "eBPF ring-buffer poll failed: {}",
                io::Error::from_raw_os_error(-result)
            )));
        }

        let dropped = read_dropped(&self._object)?;
        let ring_overflow = samples_were_dropped(self.dropped, dropped);
        self.dropped = dropped;

        let mut callback = self
            .callback
            .lock()
            .map_err(|_| io::Error::other("eBPF ring-buffer callback state was poisoned"))?;
        let malformed = std::mem::take(&mut callback.malformed);
        if malformed != 0 {
            callback.events.clear();
            callback.observed = 0;
            callback.overflowed = false;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("eBPF ring buffer contained {malformed} malformed process events"),
            ));
        }

        let observed = std::mem::take(&mut callback.observed);
        let local_overflow = std::mem::take(&mut callback.overflowed);
        events.append(&mut callback.events);
        drop(callback);

        Ok(ProcessEventPoll {
            observed,
            needs_reconcile: local_overflow || ring_overflow,
        })
    }
}

type EbpfOpened = (
    Box<dyn ProcessEventLoop>,
    Arc<dyn ProcessTrackingControl>,
    Arc<dyn ProcessCommFilter>,
);

pub(super) fn open(comm_hints: &CommHints) -> io::Result<EbpfOpened> {
    ensure_initial_pid_namespace()?;

    let mut builder = ObjectBuilder::default();
    builder
        .name("vosu_process_events")
        .map_err(|error| io::Error::other(format!("eBPF object configuration failed: {error}")))?;
    let open_object = builder
        .open_memory(BPF_OBJECT)
        .map_err(|error| io::Error::other(format!("eBPF object open failed: {error}")))?;
    let object = open_object
        .load()
        .map_err(|error| io::Error::other(format!("eBPF object load failed: {error}")))?;

    // Seed comm_hints and comm_hint_len_slots before attaching any
    // tracepoint below, so no exec/exit/rename can ever observe a
    // partially-filled or empty filter.
    let comm_hints_map = clone_map_handle(&object, "comm_hints")?;
    let comm_hint_len_slots_map = clone_map_handle(&object, "comm_hint_len_slots")?;
    let comm_filter: Arc<dyn ProcessCommFilter> = Arc::new(EbpfCommFilter {
        comm_hints: comm_hints_map,
        comm_hint_len_slots: comm_hint_len_slots_map,
        shadow: Mutex::new(BTreeSet::new()),
    });
    comm_filter.set_comm_hints(comm_hints)?;

    let exec_link = attach_raw(&object, "process_exec", "sched_process_exec")?;
    let fork_link = attach_raw(&object, "process_fork", "sched_process_fork")?;
    let exit_program = if sched_process_exit_has_group_dead() {
        "process_exit_group_dead"
    } else {
        "process_exit"
    };
    let exit_link = attach_raw(&object, exit_program, "sched_process_exit")?;
    let rename_link = attach_raw(&object, "task_rename", "task_rename")?;

    let tracked = clone_map_handle(&object, "tracked")?;
    let tracking_control: Arc<dyn ProcessTrackingControl> = Arc::new(EbpfTrackingControl {
        tracked,
        shadow: Mutex::new(BTreeSet::new()),
    });

    let callback = Arc::new(Mutex::new(CallbackState {
        events: Vec::with_capacity(MAX_PENDING_EVENTS),
        ..CallbackState::default()
    }));
    let ring_callback = Arc::clone(&callback);
    let mut ring_builder = RingBufferBuilder::new();
    let events = object
        .maps()
        .find(|map| map.name() == OsStr::new("events"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "eBPF events map is missing"))?;
    ring_builder
        .add(&events, move |sample| {
            let Ok(mut callback) = ring_callback.lock() else {
                return 1;
            };
            if let Some(event) = parse_event(sample) {
                callback.record(event);
            } else {
                callback.malformed = callback.malformed.saturating_add(1);
            }
            0
        })
        .map_err(|error| io::Error::other(format!("eBPF ring-buffer setup failed: {error}")))?;
    let ring = ring_builder
        .build()
        .map_err(|error| io::Error::other(format!("eBPF ring-buffer creation failed: {error}")))?;
    let dropped = read_dropped(&object)?;

    Ok((
        Box::new(EbpfProcessEvents {
            _links: [exec_link, fork_link, exit_link, rename_link],
            ring,
            _object: object,
            callback,
            dropped,
        }),
        tracking_control,
        comm_filter,
    ))
}
fn clone_map_handle(object: &Object, name: &str) -> io::Result<MapHandle> {
    let map = object
        .maps()
        .find(|map| map.name() == OsStr::new(name))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("eBPF {name} map is missing"),
            )
        })?;
    MapHandle::try_from(&map)
        .map_err(|error| io::Error::other(format!("cannot clone eBPF {name} map: {error}")))
}

fn sched_process_exit_has_group_dead() -> bool {
    let Ok(release) = fs::read_to_string("/proc/sys/kernel/osrelease") else {
        return false;
    };
    kernel_version_at_least(&release, 6, 16)
}

fn kernel_version_at_least(release: &str, required_major: u32, required_minor: u32) -> bool {
    let mut components = release.trim().split('.');
    let Some(major) = components.next().and_then(leading_u32) else {
        return false;
    };
    let Some(minor) = components.next().and_then(leading_u32) else {
        return false;
    };
    (major, minor) >= (required_major, required_minor)
}

fn leading_u32(component: &str) -> Option<u32> {
    let digits = component
        .as_bytes()
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    component.get(..digits)?.parse().ok()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct NamespaceIdentity {
    inode: u64,
}

fn ensure_initial_pid_namespace() -> io::Result<()> {
    let current = namespace_identity(Path::new("/proc/self/ns/pid"), "current")?;
    let status = fs::read_to_string("/proc/self/status").map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot inspect current PID namespace hierarchy: {error}"),
        )
    })?;
    let depth = parse_nspid_depth(&status)?;

    if !is_initial_pid_namespace(current, depth) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "eBPF process events require the initial PID namespace; falling back to polling",
        ));
    }

    if let Some(effective_caps) = parse_cap_eff(&status)
        && !has_ebpf_capabilities(effective_caps)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "eBPF process events require CAP_BPF and CAP_PERFMON (or CAP_SYS_ADMIN)",
        ));
    }

    Ok(())
}

fn parse_cap_eff(status: &str) -> Option<u64> {
    let cap_eff = status
        .lines()
        .find_map(|line| line.strip_prefix("CapEff:"))?
        .trim();
    u64::from_str_radix(cap_eff, 16).ok()
}

fn has_ebpf_capabilities(effective_caps: u64) -> bool {
    let has_sys_admin = effective_caps & (1_u64 << CAP_SYS_ADMIN_BIT) != 0;
    let has_bpf = effective_caps & (1_u64 << CAP_BPF_BIT) != 0;
    let has_perfmon = effective_caps & (1_u64 << CAP_PERFMON_BIT) != 0;
    has_sys_admin || (has_bpf && has_perfmon)
}

fn is_initial_pid_namespace(current: NamespaceIdentity, nspid_depth: usize) -> bool {
    current.inode == INITIAL_PID_NAMESPACE_INODE && nspid_depth == 1
}

fn namespace_identity(path: &Path, label: &str) -> io::Result<NamespaceIdentity> {
    let metadata = path.metadata().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot identify {label} PID namespace: {error}"),
        )
    })?;
    Ok(NamespaceIdentity {
        inode: metadata.ino(),
    })
}

fn parse_nspid_depth(status: &str) -> io::Result<usize> {
    let values = status
        .lines()
        .find_map(|line| line.strip_prefix("NSpid:"))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "/proc/self/status has no NSpid hierarchy",
            )
        })?;
    let mut depth = 0;
    for value in values.split_whitespace() {
        value.parse::<u32>().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "/proc/self/status has a malformed NSpid hierarchy",
            )
        })?;
        depth += 1;
    }
    if depth == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "/proc/self/status has an empty NSpid hierarchy",
        ));
    }
    Ok(depth)
}

fn attach_raw(object: &Object, program_name: &str, tracepoint_name: &str) -> io::Result<Link> {
    let program = object
        .progs_mut()
        .find(|program| program.name() == OsStr::new(program_name))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("eBPF program {program_name} is missing"),
            )
        })?;
    program
        .attach_raw_tracepoint(tracepoint_name)
        .map_err(|error| {
            io::Error::other(format!(
                "eBPF raw tracepoint attach failed for {program_name}: {error}"
            ))
        })
}

fn read_dropped(object: &Object) -> io::Result<u64> {
    let map = object
        .maps()
        .find(|map| map.name() == OsStr::new("dropped"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "eBPF dropped map is missing"))?;
    let mut value = [0_u8; 8];
    let found = map
        .lookup_into(&DROPPED_KEY, &mut value, MapFlags::ANY)
        .map_err(|error| io::Error::other(format!("eBPF dropped-counter read failed: {error}")))?;
    if !found {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "eBPF dropped counter has no zero key",
        ));
    }
    Ok(u64::from_ne_bytes(value))
}

fn samples_were_dropped(previous: u64, current: u64) -> bool {
    previous != current
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(tgid: u32, kind: u8) -> [u8; EVENT_RECORD_SIZE] {
        let mut record = [0; EVENT_RECORD_SIZE];
        record[..4].copy_from_slice(&tgid.to_ne_bytes());
        record[4] = kind;
        record
    }

    #[test]
    fn parses_only_complete_known_records() {
        assert_eq!(
            parse_event(&record(42, 1)),
            Some(ProcessEvent {
                tgid: 42,
                kind: ProcessEventKind::Inspect,
            })
        );
        assert_eq!(
            parse_event(&record(91, 2)),
            Some(ProcessEvent {
                tgid: 91,
                kind: ProcessEventKind::Exit,
            })
        );
        assert_eq!(parse_event(&record(42, 3)), None);
        assert_eq!(parse_event(&record(42, 1)[..7]), None);

        let mut nonzero_padding = record(42, 1);
        nonzero_padding[7] = 1;
        assert_eq!(parse_event(&nonzero_padding), None);
    }

    #[test]
    fn coalesces_latest_event_per_tgid_and_reconciles_mixed_kinds() {
        let mut callback = CallbackState::default();
        callback.record(ProcessEvent {
            tgid: 42,
            kind: ProcessEventKind::Inspect,
        });
        callback.record(ProcessEvent {
            tgid: 42,
            kind: ProcessEventKind::Exit,
        });

        assert_eq!(
            callback.events,
            [ProcessEvent {
                tgid: 42,
                kind: ProcessEventKind::Exit,
            }]
        );
        assert_eq!(callback.observed, 2);
        assert!(callback.overflowed);
    }

    #[test]
    fn detects_loss_including_counter_wraparound() {
        assert!(!samples_were_dropped(7, 7));
        assert!(samples_were_dropped(7, 8));
        assert!(samples_were_dropped(u64::MAX, 0));
    }

    #[test]
    fn parses_pid_namespace_hierarchy_depth() {
        assert_eq!(
            parse_nspid_depth("Name:\tvosu\nNSpid:\t231 17 4\n").unwrap(),
            3
        );
        assert!(parse_nspid_depth("Name:\tvosu\n").is_err());
        assert!(parse_nspid_depth("NSpid:\t231 invalid\n").is_err());
        assert!(parse_nspid_depth("NSpid:\t\n").is_err());
    }

    #[test]
    fn selects_group_dead_argument_only_on_supported_kernels() {
        assert!(kernel_version_at_least("6.16.0", 6, 16));
        assert!(kernel_version_at_least("7.1.4-zen1-1-zen", 6, 16));
        assert!(!kernel_version_at_least("6.15.9", 6, 16));
        assert!(!kernel_version_at_least("invalid", 6, 16));
    }

    #[test]
    fn initial_namespace_evidence_is_strict() {
        let initial = NamespaceIdentity {
            inode: INITIAL_PID_NAMESPACE_INODE,
        };
        let child = NamespaceIdentity {
            inode: INITIAL_PID_NAMESPACE_INODE + 1,
        };

        assert!(is_initial_pid_namespace(initial, 1));
        assert!(!is_initial_pid_namespace(initial, 2));
        assert!(!is_initial_pid_namespace(child, 1));
    }

    #[test]
    fn cap_eff_check_requires_sys_admin_or_bpf_and_perfmon() {
        assert_eq!(
            parse_cap_eff("Name:\tvosu\nCapEff:\t0000000000000000\n"),
            Some(0)
        );
        assert_eq!(parse_cap_eff("Name:\tvosu\n"), None);
        assert_eq!(parse_cap_eff("CapEff:\tnot-hex\n"), None);

        assert!(!has_ebpf_capabilities(0));
        assert!(!has_ebpf_capabilities(1_u64 << CAP_BPF_BIT));
        assert!(!has_ebpf_capabilities(1_u64 << CAP_PERFMON_BIT));
        assert!(has_ebpf_capabilities(
            (1_u64 << CAP_BPF_BIT) | (1_u64 << CAP_PERFMON_BIT)
        ));
        assert!(has_ebpf_capabilities(1_u64 << CAP_SYS_ADMIN_BIT));
    }
}
