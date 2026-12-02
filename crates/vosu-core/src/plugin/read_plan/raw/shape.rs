//! Bounded host-side proof cache, never an SDK trust exemption. Only exact
//! structural bytes previously validated by this host can reuse their proof.
use super::*;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub total_ops: usize,
    pub total_len: u64,
    pub ref_width_x86: bool,
    pub ref_width_x64: bool,
    pub root_is_utf8: bool,
}

#[derive(Clone, Copy)]
struct CachedOp {
    offset: i64,
    length: u32,
}

#[derive(Clone, Copy)]
struct CachedStage {
    /// `None` for `VOSU_STAGE_BASE_ROOT`; `Some(entry_byte_offset)` into `out`
    /// for `VOSU_STAGE_BASE_DEPENDENT`.
    ref_entry_offset: Option<u32>,
    base_offset: i64,
    first_op: u32,
    ops_start: u32,
    op_count: u32,
}

#[derive(Clone, Copy)]
struct CachedLevel {
    level: u32,
    stages_start: u32,
    stages_len: u32,
}

/// Pre-resolved, level-sorted execution schedule for a cached structural plan
/// shape. Built once on cache miss and shared via `Rc` on every subsequent hit,
/// avoiding per-call `plan_levels`, `sort_levels`, stage-table reads and
/// scattered op reads.
pub(super) struct CachedSchedule {
    slots: Box<[StageSlot]>,
    stages: Box<[CachedStage]>,
    levels: Box<[CachedLevel]>,
    ops: Box<[CachedOp]>,
    level_count: u32,
}

impl CachedSchedule {
    pub(super) fn level_count(&self) -> u32 {
        self.level_count
    }

    pub(super) fn slots(&self) -> &[StageSlot] {
        &self.slots
    }

    pub(super) fn run_levels(
        &self,
        ctx: &RawContext<'_>,
        root_base: &Result<u64, RawFailure>,
        bitness: ProcessBitness,
        out: &mut Vec<u8>,
        pending: &mut Vec<PendingMessage>,
    ) -> Result<(), ReadPlanError> {
        let mut batch = Batch::new();
        for level in &self.levels {
            if ctx.deadline.stage_expired(level.level as usize)? {
                return Err(ReadPlanError::TimedOut);
            }
            let level_stages =
                &self.stages[level.stages_start as usize..][..level.stages_len as usize];
            for stage in level_stages {
                let stage_base = resolve_cached_stage_base(stage, out, root_base, bitness);
                let ops = &self.ops[stage.ops_start as usize..][..stage.op_count as usize];
                if let ([_], [op], Ok(base)) = (level_stages, ops, stage_base) {
                    match resolve_op_address(base, op.offset) {
                        Some(address) => read_one_into_tail_raw(
                            ctx.memory,
                            address,
                            op.length,
                            stage.first_op,
                            out,
                            pending,
                        )?,
                        None => write_cached_op_overflow(
                            ctx,
                            stage.op_count,
                            stage.first_op,
                            (base, op.offset),
                            out,
                            pending,
                        )?,
                    }
                    continue;
                }
                let base = match stage_base {
                    Err(failure) => {
                        write_cached_stage_failure(ctx, stage, failure, out)?;
                        continue;
                    }
                    Ok(base) => base,
                };
                for (op_index, op) in ops.iter().enumerate() {
                    let global_index = stage.first_op + op_index as u32;
                    match resolve_op_address(base, op.offset) {
                        Some(address) => {
                            batch.push(ctx, (global_index, address, op.length), out, pending)?;
                        }
                        None => write_cached_op_overflow(
                            ctx,
                            stage.op_count,
                            global_index,
                            (base, op.offset),
                            out,
                            pending,
                        )?,
                    }
                }
            }
            batch.flush(ctx, out, pending)?;
        }
        Ok(())
    }
}

#[inline]
fn resolve_cached_stage_base(
    stage: &CachedStage,
    out: &[u8],
    root_base: &Result<u64, RawFailure>,
    bitness: ProcessBitness,
) -> Result<u64, RawFailure> {
    let unresolved = match stage.ref_entry_offset {
        None => (*root_base)?,
        Some(entry_offset) => {
            let entry: vosu_read_result_flat = read_struct_at(out, entry_offset as usize);
            match vosu_read_result_kind::try_from(entry.kind) {
                Ok(vosu_read_result_kind::VOSU_READ_OK) => {
                    let bytes = &out[entry.bytes_offset as usize..][..entry.bytes_len as usize];
                    bytes_to_pointer(bytes, bitness)
                }
                Ok(vosu_read_result_kind::VOSU_READ_NOT_READY) => return Err(RawFailure::NotReady),
                Ok(vosu_read_result_kind::VOSU_READ_ERROR) => {
                    let code =
                        vosu_read_error_code::try_from(entry.error_code).unwrap_or_else(|()| {
                            unreachable!("execute_into only writes a valid error_code")
                        });
                    return Err(RawFailure::Error(code.into()));
                }
                Ok(vosu_read_result_kind::VOSU_READ_UNSUPPORTED) | Err(()) => {
                    unreachable!(
                        "execute_into never writes VOSU_READ_UNSUPPORTED or an invalid kind"
                    )
                }
            }
        }
    };
    checked_add_signed_raw(unresolved, stage.base_offset)
}

#[cold]
fn write_cached_stage_failure(
    ctx: &RawContext<'_>,
    stage: &CachedStage,
    failure: RawFailure,
    out: &mut [u8],
) -> Result<(), ReadPlanError> {
    if !ctx.memory.is_alive() {
        return Err(ReadPlanError::TargetGone);
    }
    let entry = match failure {
        RawFailure::NotReady => not_ready_entry(),
        RawFailure::Error(code) => error_entry(code, 0, 0),
    };
    for op_index in 0..stage.op_count {
        write_entry(out, (stage.first_op + op_index) as usize, &entry);
    }
    Ok(())
}

#[cold]
fn write_cached_op_overflow(
    ctx: &RawContext<'_>,
    op_count: u32,
    global_index: u32,
    (base, offset): (u64, i64),
    out: &mut [u8],
    pending: &mut Vec<PendingMessage>,
) -> Result<(), ReadPlanError> {
    if op_count == 1 && !ctx.memory.is_alive() {
        return Err(ReadPlanError::TargetGone);
    }
    write_entry(
        out,
        global_index as usize,
        &error_entry(ReadErrorCode::AddressOverflow, 0, 0),
    );
    pending.push(PendingMessage {
        global_index,
        overflow: true,
        message: op_overflow_message(base, offset),
    });
    Ok(())
}

fn build_cached_schedule(
    payload: &[u8],
    header: &vosu_read_plan_submit_header,
    total_ops: usize,
) -> CachedSchedule {
    let count = header.stage_count as usize;
    let stage_size = size_of::<vosu_stage_header>();
    let op_size = size_of::<vosu_plan_op>();
    let mut slots: Vec<StageSlot> = Vec::with_capacity(count);
    let mut order: Vec<u64> = Vec::with_capacity(count);
    let mut first_op = 0u32;
    let mut level_count = 0u32;
    for index in 0..count {
        let stage: vosu_stage_header =
            read_struct_at(payload, header.stages_offset as usize + index * stage_size);
        let level = match vosu_stage_base_kind::try_from(stage.base.kind) {
            Ok(vosu_stage_base_kind::VOSU_STAGE_BASE_ROOT) => 0,
            Ok(vosu_stage_base_kind::VOSU_STAGE_BASE_DEPENDENT) => {
                slots[stage.base.ref_stage as usize].level + 1
            }
            Err(()) => {
                unreachable!(
                    "validate_read_plan_submit already rejected an invalid stage base kind"
                )
            }
        };
        level_count = level_count.max(level + 1);
        slots.push(StageSlot {
            header: stage,
            level,
            first_op,
        });
        order.push(u64::from(level) << 32 | index as u64);
        first_op += stage.op_count;
    }
    sort_levels(&mut order);
    let mut stages = Vec::with_capacity(count);
    let mut levels = Vec::with_capacity(level_count as usize);
    let mut ops = Vec::with_capacity(total_ops);
    for level_stages in order.chunk_by(|a, b| a >> 32 == b >> 32) {
        let stages_start = stages.len() as u32;
        let level = (level_stages[0] >> 32) as u32;
        for &key in level_stages {
            let slot = &slots[key as u32 as usize];
            let stage = &slot.header;
            let ref_entry_offset = match vosu_stage_base_kind::try_from(stage.base.kind) {
                Ok(vosu_stage_base_kind::VOSU_STAGE_BASE_ROOT) => None,
                Ok(vosu_stage_base_kind::VOSU_STAGE_BASE_DEPENDENT) => {
                    let ref_index =
                        slots[stage.base.ref_stage as usize].first_op + stage.base.ref_op;
                    Some((RESULT_HEADER_SIZE + ref_index as usize * RESULT_ENTRY_SIZE) as u32)
                }
                Err(()) => unreachable!(
                    "validate_read_plan_submit already rejected an invalid stage base kind"
                ),
            };
            let ops_start = ops.len() as u32;
            for op_index in 0..stage.op_count as usize {
                let op: vosu_plan_op =
                    read_struct_at(payload, stage.ops_offset as usize + op_index * op_size);
                ops.push(CachedOp {
                    offset: op.offset,
                    length: op.length,
                });
            }
            stages.push(CachedStage {
                ref_entry_offset,
                base_offset: stage.base.offset,
                first_op: slot.first_op,
                ops_start,
                op_count: stage.op_count,
            });
        }
        levels.push(CachedLevel {
            level,
            stages_start,
            stages_len: level_stages.len() as u32,
        });
    }
    CachedSchedule {
        slots: slots.into_boxed_slice(),
        stages: stages.into_boxed_slice(),
        levels: levels.into_boxed_slice(),
        ops: ops.into_boxed_slice(),
        level_count,
    }
}

#[derive(Default)]
struct Entry {
    payload: Vec<u8>,
    layout: Option<Layout>,
    schedule: Option<Rc<CachedSchedule>>,
}

#[derive(Default)]
struct Cache {
    entries: [Entry; 16],
    next: usize,
    last_hit: usize,
}

thread_local! {
    static LAST: RefCell<Cache> = RefCell::new(Cache::default());
}

#[inline]
fn entry_matches(entry: &Entry, payload: &[u8]) -> bool {
    // Plan IDs and absolute root addresses are execution data, not layout.
    // No hash collision can authorize an unchecked read: compare all other
    // bytes, including lengths, offsets, references and reserved fields.
    const ADDRESS: usize = std::mem::offset_of!(vosu_read_plan_submit_header, root)
        + std::mem::offset_of!(vosu_plan_base_flat, address);
    payload.len() == entry.payload.len()
        && payload[8..ADDRESS] == entry.payload[8..ADDRESS]
        && payload[ADDRESS + 8..] == entry.payload[ADDRESS + 8..]
}

#[cfg(test)]
pub(super) fn validate(
    payload: &[u8],
    flags: u32,
) -> Result<(vosu_read_plan_submit_header, Layout), ExecuteBytesError> {
    validate_with_schedule(payload, flags).map(|(header, layout, _)| (header, layout))
}

pub(super) fn validate_with_schedule(
    payload: &[u8],
    flags: u32,
) -> Result<
    (
        vosu_read_plan_submit_header,
        Layout,
        Option<Rc<CachedSchedule>>,
    ),
    ExecuteBytesError,
> {
    validate_flags(vosu_opcode::VOSU_OP_READ_PLAN_SUBMIT, flags)
        .map_err(|error| ExecuteBytesError::Message(error.into()))?;
    validate_inner(payload, true)
}

/// Validates a `VOSU_OP_READ_PLAN_SUBMIT` payload whose `flags` were already
/// checked by the caller, returning whether its root module name (if any) is
/// UTF-8. Does not build or clone an execution schedule.
pub(super) fn validate_prechecked(payload: &[u8]) -> Result<bool, ExecuteBytesError> {
    validate_inner(payload, false).map(|(_, layout, _)| layout.root_is_utf8)
}

fn validate_inner(
    payload: &[u8],
    need_schedule: bool,
) -> Result<
    (
        vosu_read_plan_submit_header,
        Layout,
        Option<Rc<CachedSchedule>>,
    ),
    ExecuteBytesError,
> {
    let header: vosu_read_plan_submit_header =
        read_flat_header(payload).map_err(|error| ExecuteBytesError::Message(error.into()))?;
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        let cache = &mut *last;
        let mru = cache.last_hit;
        if let Some(layout) = cache.entries[mru].layout
            && entry_matches(&cache.entries[mru], payload)
        {
            let entry = &mut cache.entries[mru];
            let schedule = if need_schedule {
                Some(Rc::clone(entry.schedule.get_or_insert_with(|| {
                    Rc::new(build_cached_schedule(payload, &header, layout.total_ops))
                })))
            } else {
                None
            };
            return Ok((header, layout, schedule));
        }
        for (idx, entry) in cache.entries.iter_mut().enumerate() {
            if idx == mru {
                continue;
            }
            if let Some(layout) = entry.layout
                && entry_matches(entry, payload)
            {
                let schedule = if need_schedule {
                    Some(Rc::clone(entry.schedule.get_or_insert_with(|| {
                        Rc::new(build_cached_schedule(payload, &header, layout.total_ops))
                    })))
                } else {
                    None
                };
                cache.last_hit = idx;
                return Ok((header, layout, schedule));
            }
        }
        validate_read_plan_submit(payload)
            .map_err(|error| ExecuteBytesError::Message(error.into()))?;
        let root_is_module = vosu_plan_base_kind::try_from(header.root.kind)
            == Ok(vosu_plan_base_kind::VOSU_BASE_MODULE);
        let root_is_utf8 = !root_is_module || module_name_str(payload, &header.root).is_ok();
        let mut layout = Layout {
            total_ops: 0,
            total_len: 0,
            // These proofs are reusable only with the exact structural bytes
            // compared above. Keep both bitnesses: a reader thread may switch
            // between sessions without changing the encoded plan.
            ref_width_x86: validate_read_plan_ref_op_width(payload, 4).is_ok(),
            ref_width_x64: validate_read_plan_ref_op_width(payload, 8).is_ok(),
            root_is_utf8,
        };
        // Noncanonical raw input may alias stage/op tables or a module name
        // with the ignored header bytes. Execute it after full validation,
        // but never cache it.
        let mut cacheable = header.stages_offset as usize
            >= size_of::<vosu_read_plan_submit_header>()
            && (!root_is_module
                || header.root.module_name_len == 0
                || header.root.module_name_offset as usize
                    >= size_of::<vosu_read_plan_submit_header>());
        for index in 0..header.stage_count as usize {
            let stage: vosu_stage_header = read_struct_at(
                payload,
                header.stages_offset as usize + index * size_of::<vosu_stage_header>(),
            );
            cacheable &= stage.ops_offset as usize >= size_of::<vosu_read_plan_submit_header>();
            layout.total_ops += stage.op_count as usize;
            for index in 0..stage.op_count as usize {
                let op: vosu_plan_op = read_struct_at(
                    payload,
                    stage.ops_offset as usize + index * size_of::<vosu_plan_op>(),
                );
                layout.total_len += u64::from(op.length);
            }
        }
        let schedule = if cacheable {
            let next = cache.next;
            let built = need_schedule
                .then(|| Rc::new(build_cached_schedule(payload, &header, layout.total_ops)));
            let entry = &mut cache.entries[next];
            entry.payload.clear();
            entry.payload.extend_from_slice(payload);
            entry.layout = Some(layout);
            entry.schedule = built.as_ref().map(Rc::clone);
            cache.last_hit = next;
            cache.next = (next + 1) % cache.entries.len();
            built
        } else {
            None
        };
        Ok((header, layout, schedule))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use vosu_plugin_api::{
        Message, PlanBase, PlanOp, ReadPlanSubmit, Stage, StageBase, vosu_stage_base,
    };

    fn payload() -> Vec<u8> {
        Message::ReadPlanSubmit(ReadPlanSubmit {
            plan: 1,
            handle: 1,
            root: PlanBase::Absolute(0x1000),
            stages: vec![Stage {
                base: StageBase::Root,
                base_offset: 0,
                ops: vec![PlanOp {
                    offset: 0,
                    length: 4,
                }],
            }],
            sync: false,
        })
        .encode_payload()
        .unwrap()
    }

    #[test]
    fn alternating_shapes_retain_bounded_exact_proofs() {
        LAST.with(|cache| *cache.borrow_mut() = Cache::default());
        let mut plans = Vec::new();
        for length in 1u32..=16 {
            let mut bytes = payload();
            let header: vosu_read_plan_submit_header = read_flat_header(&bytes).unwrap();
            let stage: vosu_stage_header = read_struct_at(&bytes, header.stages_offset as usize);
            bytes[stage.ops_offset as usize + 8..stage.ops_offset as usize + 12]
                .copy_from_slice(&length.to_ne_bytes());
            assert_eq!(validate(&bytes, 0).unwrap().1.total_len, u64::from(length));
            plans.push(bytes);
        }
        LAST.with(|cache| assert_eq!(cache.borrow().next, 0));
        for bytes in &plans {
            validate(bytes, 0).unwrap();
        }
        // A hit does not replace any proof, unlike the previous last-only cache.
        LAST.with(|cache| assert_eq!(cache.borrow().next, 0));
        let mut invalid = plans[0].clone();
        let header: vosu_read_plan_submit_header = read_flat_header(&invalid).unwrap();
        let stage: vosu_stage_header = read_struct_at(&invalid, header.stages_offset as usize);
        invalid[stage.ops_offset as usize + 12] = 1;
        assert!(validate(&invalid, 0).is_err());
    }

    #[test]
    fn changed_layout_and_flags_cannot_reuse_a_valid_proof() {
        let bytes = payload();
        validate(&bytes, 0).unwrap();
        let header: vosu_read_plan_submit_header = read_flat_header(&bytes).unwrap();
        let stage: vosu_stage_header = read_struct_at(&bytes, header.stages_offset as usize);
        let mut malformed = bytes.clone();
        // Same allocation, shape and total length: only one reserved op byte changes.
        malformed[stage.ops_offset as usize + 12] = 1;
        assert!(validate(&malformed, 0).is_err());
        assert!(validate(&bytes, u32::MAX).is_err());
        let mut changed_data = bytes.clone();
        changed_data[..8].copy_from_slice(&2u64.to_ne_bytes());
        let address = std::mem::offset_of!(vosu_read_plan_submit_header, root)
            + std::mem::offset_of!(vosu_plan_base_flat, address);
        changed_data[address..address + 8].copy_from_slice(&0x2000u64.to_ne_bytes());
        let (header, layout) = validate(&changed_data, 0).unwrap();
        assert_eq!(header.plan, 2);
        assert_eq!(header.root.address, 0x2000);
        assert_eq!(layout.total_ops, 1);
        assert_eq!(layout.total_len, 4);
    }

    #[test]
    fn cached_width_proofs_follow_layout_not_session_bitness() {
        for width in [4, 8, 1, 4] {
            let bytes = Message::ReadPlanSubmit(ReadPlanSubmit {
                plan: 1,
                handle: 1,
                root: PlanBase::Absolute(0x1000),
                stages: vec![
                    Stage {
                        base: StageBase::Root,
                        base_offset: 0,
                        ops: vec![PlanOp {
                            offset: 0,
                            length: width,
                        }],
                    },
                    Stage {
                        base: StageBase::Dependent {
                            ref_stage: 0,
                            ref_op: 0,
                        },
                        base_offset: 0,
                        ops: vec![PlanOp {
                            offset: 0,
                            length: 1,
                        }],
                    },
                ],
                sync: false,
            })
            .encode_payload()
            .unwrap();
            // Second validation hits the structural proof cache. Both proofs
            // must remain valid when a submitting thread switches session.
            for _ in 0..2 {
                let (_, layout) = validate(&bytes, 0).unwrap();
                assert_eq!(layout.ref_width_x86, width == 4);
                assert_eq!(layout.ref_width_x64, width == 8);
            }
        }
    }

    #[test]
    fn aliased_header_tables_never_enter_the_proof_cache() {
        let mut bytes = payload();
        // A zero-op stage aliases plan/handle fields. A new plan id then changes
        // its kind, which must still be rejected on the next submit.
        let stage = vosu_stage_header {
            base: vosu_stage_base {
                kind: 0,
                ref_stage: 0,
                ref_op: 0,
                reserved: 0,
                offset: 0,
            },
            ops_offset: 0,
            op_count: 0,
        };
        write_struct_at(&mut bytes, 0, &stage);
        let mut header: vosu_read_plan_submit_header = read_flat_header(&bytes).unwrap();
        header.stages_offset = 0;
        header.stage_count = 1;
        write_struct_at(&mut bytes, 0, &header);
        assert!(validate(&bytes, 0).is_ok());
        bytes[0] = 2;
        assert!(validate(&bytes, 0).is_err());
    }

    #[test]
    fn aliased_module_name_never_enters_the_proof_cache() {
        let mut bytes = Message::ReadPlanSubmit(ReadPlanSubmit {
            plan: u64::from_le_bytes(*b"osu!.exe"),
            handle: 1,
            root: PlanBase::Module {
                name: "osu!.exe".to_owned(),
                offset: 0,
            },
            stages: vec![Stage {
                base: StageBase::Root,
                base_offset: 0,
                ops: vec![PlanOp {
                    offset: 0,
                    length: 4,
                }],
            }],
            sync: false,
        })
        .encode_payload()
        .unwrap();
        let mut header: vosu_read_plan_submit_header = read_flat_header(&bytes).unwrap();
        header.root.module_name_offset = 0;
        header.root.module_name_len = 8;
        write_struct_at(&mut bytes, 0, &header);
        assert!(validate_prechecked(&bytes).unwrap());
        bytes[0] = 0xff;
        assert!(!validate_prechecked(&bytes).unwrap());
    }

    #[test]
    fn cached_schedule_sorts_unsorted_levels_and_resolves_refs() {
        LAST.with(|cache| *cache.borrow_mut() = Cache::default());
        let bytes = Message::ReadPlanSubmit(ReadPlanSubmit {
            plan: 7,
            handle: 1,
            root: PlanBase::Absolute(0x1000),
            stages: vec![
                Stage {
                    base: StageBase::Root,
                    base_offset: 0,
                    ops: vec![PlanOp {
                        offset: 0,
                        length: 8,
                    }],
                },
                Stage {
                    base: StageBase::Dependent {
                        ref_stage: 0,
                        ref_op: 0,
                    },
                    base_offset: 4,
                    ops: vec![PlanOp {
                        offset: 8,
                        length: 4,
                    }],
                },
                Stage {
                    base: StageBase::Root,
                    base_offset: 16,
                    ops: vec![PlanOp {
                        offset: 0,
                        length: 4,
                    }],
                },
            ],
            sync: false,
        })
        .encode_payload()
        .unwrap();
        let (_, layout1, sched1) = validate_with_schedule(&bytes, 0).unwrap();
        let (_, layout2, sched2) = validate_with_schedule(&bytes, 0).unwrap();
        assert_eq!(layout1.total_ops, 3);
        assert_eq!(layout2.total_ops, 3);
        let sched1 = sched1.expect("cacheable plan builds schedule");
        let sched2 = sched2.expect("cache hit reuses schedule");
        assert!(Rc::ptr_eq(&sched1, &sched2));
        assert_eq!(sched1.level_count(), 2);
        assert_eq!(sched1.levels.len(), 2);
        // Level 0 groups both root stages (stage 0 and stage 2); level 1 has stage 1.
        assert_eq!(sched1.levels[0].stages_len, 2);
        assert_eq!(sched1.levels[1].stages_len, 1);
        assert_eq!(
            sched1.stages[2].ref_entry_offset,
            Some(RESULT_HEADER_SIZE as u32)
        );
    }
}
