//! Batched `process_vm_readv` planning and coalescing for [`LinuxProcessMemory`].

use std::mem::MaybeUninit;

use vosu_plugin_api::memory::{MemoryError, ReadRequest};

use super::{LinuxProcessMemory, STACK_IOVEC_CAPACITY};

#[derive(Clone, Copy)]
struct Entry {
    start: usize,
    end: usize,
    index: usize,
}

#[derive(Clone, Copy)]
struct Span {
    start: usize,
    end: usize,
    first: usize,
    members: usize,
    offset: usize,
}

impl LinuxProcessMemory {
    /// Reads a batch directly through `process_vm_readv`, coalescing nearby requests that share
    /// pages (without touching unreferenced intermediate pages) into one remote range each.
    ///
    /// Batches up to [`STACK_IOVEC_CAPACITY`] non-empty requests stay entirely on the stack in
    /// uninitialized buffers so uncoalesced batches do a single pass without zeroing scratch
    /// space.
    pub(super) fn read_many_direct(
        &self,
        reads: &mut [ReadRequest<'_>],
    ) -> Result<(), MemoryError> {
        const CAPACITY: usize = STACK_IOVEC_CAPACITY;
        const GAP: usize = 512;
        const SCRATCH: usize = 4096;
        const PAGE: usize = 4096;

        let mut order = [MaybeUninit::<Entry>::uninit(); CAPACITY];
        let mut count = 0usize;
        let mut already_sorted = true;
        let mut prev_start = 0usize;
        let mut spilled = false;
        for (index, request) in reads.iter().enumerate() {
            if request.dst.is_empty() {
                continue;
            }
            let end = request
                .address
                .checked_add(request.dst.len())
                .ok_or(MemoryError::AddressOverflow {
                    base: request.address,
                    offset: request.dst.len(),
                })?;
            if count == CAPACITY {
                spilled = true;
                break;
            }
            if count > 0 && request.address < prev_start {
                already_sorted = false;
            }
            prev_start = request.address;
            order[count].write(Entry {
                start: request.address,
                end,
                index,
            });
            count += 1;
        }
        if spilled {
            return self.read_many_direct_heap(reads);
        }
        if count == 0 {
            return Ok(());
        }
        // SAFETY: `order[..count]` was initialized in the loop above.
        let order =
            unsafe { std::slice::from_raw_parts_mut(order.as_mut_ptr().cast::<Entry>(), count) };
        if count == 1 {
            let entry = order[0];
            return self.read_one(reads[entry.index].dst, entry.start);
        }
        if !already_sorted {
            order.sort_unstable_by_key(|entry| entry.start);
        }

        let mut spans = [MaybeUninit::<Span>::uninit(); CAPACITY];
        let mut span_count = 0usize;
        for (member, entry) in order.iter().enumerate() {
            if span_count > 0 {
                // SAFETY: `spans[span_count - 1]` was initialized in an earlier iteration.
                let span = unsafe { spans[span_count - 1].assume_init_mut() };
                let joined_end = span.end.max(entry.end);
                if entry.start <= span.end.saturating_add(GAP)
                    && entry.start / PAGE <= (span.end - 1) / PAGE + 1
                    && joined_end - span.start <= SCRATCH
                {
                    span.end = joined_end;
                    span.members += 1;
                    continue;
                }
            }
            spans[span_count].write(Span {
                start: entry.start,
                end: entry.end,
                first: member,
                members: 1,
                offset: 0,
            });
            span_count += 1;
        }
        // SAFETY: `spans[..span_count]` was initialized in the loop above.
        let spans = unsafe {
            std::slice::from_raw_parts_mut(spans.as_mut_ptr().cast::<Span>(), span_count)
        };
        if span_count < count {
            let mut scratch_len = 0usize;
            for span in spans.iter_mut() {
                if span.members > 1 {
                    span.offset = scratch_len;
                    scratch_len += span.end - span.start;
                }
            }
            if scratch_len <= SCRATCH {
                return self.read_many_coalesced_spans::<SCRATCH>(reads, order, spans, scratch_len);
            }
        }

        let mut local = [MaybeUninit::<libc::iovec>::uninit(); CAPACITY];
        let mut remote = [MaybeUninit::<libc::iovec>::uninit(); CAPACITY];
        let mut iov_count = 0usize;
        let mut expected = 0usize;
        for request in reads.iter_mut() {
            if request.dst.is_empty() {
                continue;
            }
            let len = request.dst.len();
            expected += len;
            local[iov_count].write(libc::iovec {
                iov_base: request.dst.as_mut_ptr().cast(),
                iov_len: len,
            });
            remote[iov_count].write(libc::iovec {
                iov_base: request.address as *mut libc::c_void,
                iov_len: len,
            });
            iov_count += 1;
        }
        // SAFETY: `local[..iov_count]` and `remote[..iov_count]` were initialized above.
        let (local, remote) = unsafe {
            (
                std::slice::from_raw_parts_mut(
                    local.as_mut_ptr().cast::<libc::iovec>(),
                    iov_count,
                ),
                std::slice::from_raw_parts(remote.as_ptr().cast::<libc::iovec>(), iov_count),
            )
        };
        self.read_iov_chunks(local, remote, expected)
    }

    fn read_many_coalesced_spans<const SCRATCH: usize>(
        &self,
        reads: &mut [ReadRequest<'_>],
        order: &[Entry],
        spans: &[Span],
        scratch_len: usize,
    ) -> Result<(), MemoryError> {
        let mut scratch = [MaybeUninit::<u8>::uninit(); SCRATCH];
        let scratch_ptr = scratch.as_mut_ptr().cast::<u8>();
        // Zero only the active prefix so test adapters and short-read retries never observe
        // uninitialized bytes while avoiding a full SCRATCH memset.
        // SAFETY: `scratch_len <= SCRATCH`, so the byte range lies within `scratch`.
        unsafe {
            std::ptr::write_bytes(scratch_ptr, 0, scratch_len);
        }
        let mut local = [MaybeUninit::<libc::iovec>::uninit(); STACK_IOVEC_CAPACITY];
        let mut remote = [MaybeUninit::<libc::iovec>::uninit(); STACK_IOVEC_CAPACITY];
        let mut expected = 0usize;
        for (index, span) in spans.iter().enumerate() {
            let len = span.end - span.start;
            expected += len;
            local[index].write(if span.members == 1 {
                let dst = &mut reads[order[span.first].index].dst;
                libc::iovec {
                    iov_base: dst.as_mut_ptr().cast(),
                    iov_len: dst.len(),
                }
            } else {
                libc::iovec {
                    // SAFETY: the checked total scratch length covers this disjoint span.
                    iov_base: unsafe { scratch_ptr.add(span.offset) }.cast(),
                    iov_len: len,
                }
            });
            remote[index].write(libc::iovec {
                iov_base: span.start as *mut libc::c_void,
                iov_len: len,
            });
        }
        let span_count = spans.len();
        // SAFETY: `local[..span_count]` and `remote[..span_count]` were initialized above.
        let (local, remote) = unsafe {
            (
                std::slice::from_raw_parts_mut(
                    local.as_mut_ptr().cast::<libc::iovec>(),
                    span_count,
                ),
                std::slice::from_raw_parts(remote.as_ptr().cast::<libc::iovec>(), span_count),
            )
        };
        self.read_iov_chunks(local, remote, expected)?;
        // SAFETY: `scratch[..scratch_len]` was initialized before `read_iov_chunks`.
        let scratch = unsafe { std::slice::from_raw_parts(scratch_ptr, scratch_len) };
        for span in spans {
            if span.members == 1 {
                continue;
            }
            for entry in &order[span.first..span.first + span.members] {
                let from = span.offset + (entry.start - span.start);
                reads[entry.index]
                    .dst
                    .copy_from_slice(&scratch[from..from + (entry.end - entry.start)]);
            }
        }
        Ok(())
    }

    #[cold]
    fn read_many_direct_heap(&self, reads: &mut [ReadRequest<'_>]) -> Result<(), MemoryError> {
        let mut locals = Vec::with_capacity(reads.len());
        let mut remotes = Vec::with_capacity(reads.len());
        let mut expected = 0usize;
        for request in reads {
            if request.dst.is_empty() {
                continue;
            }
            let len = request.dst.len();
            request
                .address
                .checked_add(len)
                .ok_or(MemoryError::AddressOverflow {
                    base: request.address,
                    offset: len,
                })?;
            expected += len;
            locals.push(libc::iovec {
                iov_base: request.dst.as_mut_ptr().cast(),
                iov_len: len,
            });
            remotes.push(libc::iovec {
                iov_base: request.address as *mut libc::c_void,
                iov_len: len,
            });
        }
        if locals.is_empty() {
            return Ok(());
        }
        self.read_iov_chunks(&mut locals, &remotes, expected)
    }

    fn read_iov_chunks(
        &self,
        local: &mut [libc::iovec],
        remote: &[libc::iovec],
        expected: usize,
    ) -> Result<(), MemoryError> {
        let iov_max = *self.iov_max.get_or_init(|| self.syscall.iov_max().max(1));
        if local.len() <= iov_max {
            return self.read_batch_iov_with_len(local, remote, expected);
        }
        for (local, remote) in local.chunks_mut(iov_max).zip(remote.chunks(iov_max)) {
            self.read_batch_iov(local, remote)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use vosu_plugin_api::memory::{ProcessMemory, ReadRequest};

    use super::super::tests::{add_process, fixture};
    use super::super::{LinuxProcessMemory, ProcessVmReadv};

    struct ExactRecorder {
        calls: AtomicUsize,
        iovecs: AtomicUsize,
    }

    impl ProcessVmReadv for ExactRecorder {
        fn readv(
            &self,
            _pid: libc::pid_t,
            local: &mut [libc::iovec],
            remote: &[libc::iovec],
        ) -> Result<usize, i32> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.iovecs.fetch_add(remote.len(), Ordering::SeqCst);
            let mut total = 0usize;
            for (local, remote) in local.iter_mut().zip(remote) {
                // SAFETY: test adapter receives borrowed destination buffers.
                let dst = unsafe {
                    std::slice::from_raw_parts_mut(local.iov_base.cast::<u8>(), local.iov_len)
                };
                for (index, byte) in dst.iter_mut().enumerate() {
                    *byte = (remote.iov_base as usize + index) as u8;
                }
                total += remote.iov_len;
            }
            Ok(total)
        }

        fn iov_max(&self) -> usize {
            1024
        }
    }

    #[test]
    fn uncoalesced_40_entry_batch_stays_on_stack_and_preserves_bytes() {
        let fixture = fixture();
        add_process(fixture.path(), 20, 2, b"osu!\0", "");
        let syscall = Arc::new(ExactRecorder {
            calls: AtomicUsize::new(0),
            iovecs: AtomicUsize::new(0),
        });
        let memory =
            LinuxProcessMemory::with_parts(20, fixture.path().to_path_buf(), syscall.clone());
        let mut destinations = [[0u8; 4]; 40];
        let mut requests: Vec<_> = destinations
            .iter_mut()
            .enumerate()
            .map(|(index, dst)| ReadRequest::new(0x1000 + index * 0x1000, dst))
            .collect();

        memory
            .read_many(&mut requests)
            .expect("40-entry uncoalesced batch");

        for (index, destination) in destinations.iter().enumerate() {
            let base = 0x1000 + index * 0x1000;
            let expected: [u8; 4] = std::array::from_fn(|offset| (base + offset) as u8);
            assert_eq!(*destination, expected, "entry {index}");
        }
        assert_eq!(syscall.calls.load(Ordering::SeqCst), 1);
        assert_eq!(syscall.iovecs.load(Ordering::SeqCst), 40);
    }

    #[test]
    fn already_sorted_coalesced_batch_merges_same_page_spans() {
        let fixture = fixture();
        add_process(fixture.path(), 20, 2, b"osu!\0", "");
        let syscall = Arc::new(ExactRecorder {
            calls: AtomicUsize::new(0),
            iovecs: AtomicUsize::new(0),
        });
        let memory =
            LinuxProcessMemory::with_parts(20, fixture.path().to_path_buf(), syscall.clone());
        let mut a = [0u8; 8];
        let mut b = [0u8; 4];
        let mut c = [0u8; 8];
        let mut requests = [
            ReadRequest::new(0x1010, &mut a),
            ReadRequest::new(0x1040, &mut b),
            ReadRequest::new(0x5000, &mut c),
        ];

        memory.read_many(&mut requests).expect("coalesced batch");

        assert_eq!(a, [0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17]);
        assert_eq!(b, [0x40, 0x41, 0x42, 0x43]);
        assert_eq!(c, [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07]);
        assert_eq!(syscall.calls.load(Ordering::SeqCst), 1);
        assert_eq!(syscall.iovecs.load(Ordering::SeqCst), 2);
    }
}
