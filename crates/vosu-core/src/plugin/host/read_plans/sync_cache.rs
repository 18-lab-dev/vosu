//! One bounded successful lookup per calling thread. No lock spans a plugin call.
use super::*;
use crate::plugin::dispatch::{DispatchTarget, PluginCtx};
use crate::plugin::execution::ProcessEndpoint;
use std::sync::{Weak, atomic::AtomicU64};

enum CachedTarget {
    Local {
        vtable: vosu_plugin_api::vosu_plugin_vtable,
        ctx: PluginCtx,
    },
    Process(Weak<dyn ProcessEndpoint>),
}

impl CachedTarget {
    fn from_target(target: &DispatchTarget) -> Self {
        match target {
            DispatchTarget::Local { vtable, ctx } => Self::Local {
                vtable: *vtable,
                ctx: *ctx,
            },
            DispatchTarget::Process(endpoint) => Self::Process(Arc::downgrade(endpoint)),
        }
    }

    fn upgrade(&self) -> Option<DispatchTarget> {
        match self {
            Self::Local { vtable, ctx } => Some(DispatchTarget::Local {
                vtable: *vtable,
                ctx: *ctx,
            }),
            Self::Process(weak) => weak.upgrade().map(DispatchTarget::Process),
        }
    }
}

pub(super) struct ResolvedSync {
    pub(super) memory: Arc<SessionMemory>,
    /// Live dispatch target and the `topology_generation` under which it was
    /// observed; `None` when the instance was not yet `Live`.
    pub(super) target: Option<(DispatchTarget, u64)>,
}

struct Cached {
    host: Weak<PluginHost>,
    instance: PluginInstanceId,
    handle: SessionHandle,
    epoch: Arc<AtomicU64>,
    generation: u64,
    topology_gen: u64,
    // A reader thread must not keep a detached process handle or retired
    // endpoint alive.
    memory: Weak<SessionMemory>,
    target: Option<CachedTarget>,
}

thread_local! {
    static LAST: RefCell<Option<Cached>> = const { RefCell::new(None) };
}

pub(super) fn resolve(
    host: &PluginHost,
    instance: PluginInstanceId,
    handle: SessionHandle,
) -> Result<ResolvedSync, vosu_status> {
    LAST.with(|last| {
        let mut last = last.borrow_mut();
        if !host.shutting_down.load(Ordering::Acquire)
            && let Some(cached) = last.as_ref()
            && Weak::ptr_eq(&cached.host, &host.self_ref)
            && cached.instance == instance
            && cached.handle == handle
            && cached.epoch.load(Ordering::Acquire) == cached.generation
            && host.topology_generation.load(Ordering::Acquire) == cached.topology_gen
            && let Some(memory) = cached.memory.upgrade()
        {
            let target = cached
                .target
                .as_ref()
                .and_then(CachedTarget::upgrade)
                .map(|target| (target, cached.topology_gen));
            return Ok(ResolvedSync { memory, target });
        }
        // Same lock order as before: instances then sessions. Both are released
        // before fallible native opens, execution, and reentrant result delivery.
        let (pid, epoch, generation, live_target, topology_gen) = {
            let instances = host
                .instances
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let slot = instances
                .get(&instance)
                .ok_or(vosu_status::VOSU_ERR_INVALID_ARGUMENT)?;
            let plugin = slot.plugin_id();
            let live_target = match slot {
                InstanceSlot::Live(entry) => Some(entry.instance.dispatch_target()),
                InstanceSlot::Creating { .. } | InstanceSlot::Destroying { .. } => None,
            };
            let topology_gen = host.topology_generation.load(Ordering::Relaxed);
            let sessions = host.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            // §5 UnknownHandle (A2b), as `resolve_owned_session` applies it.
            let (owner, pid) =
                sessions
                    .owner_and_pid(handle)
                    .ok_or(if sessions.was_issued(handle) {
                        vosu_status::VOSU_ERR_TARGET_GONE
                    } else {
                        vosu_status::VOSU_ERR_INVALID_ARGUMENT
                    })?;
            if owner != plugin {
                return Err(vosu_status::VOSU_ERR_PERMISSION_DENIED);
            }
            let epoch = sessions.read_cache_epoch();
            let generation = epoch.load(Ordering::Relaxed);
            (pid, epoch, generation, live_target, topology_gen)
        };
        let memory = host
            .session_memory(handle, pid)
            .map_err(vosu_status::from)?;
        // If detach raced the open, this stale generation can never hit the
        // fast path, including when this OS PID is reused by another process.
        let cached_target = live_target.as_ref().map(CachedTarget::from_target);
        *last = Some(Cached {
            host: host.self_ref.clone(),
            instance,
            handle,
            epoch,
            generation,
            topology_gen,
            memory: Arc::downgrade(&memory),
            target: cached_target,
        });
        Ok(ResolvedSync {
            memory,
            target: live_target.map(|target| (target, topology_gen)),
        })
    })
}
