//! Typed scalar comparison and reusable encoded buffers for whole CBOR subtrees.
use super::OsuPointer;
use vosu_plugin_api::{PublishBatchWriter, PublishValueRef};

pub trait ProjectionSink {
    /// Whether this pointer's inputs changed. Cold/custom sinks visit everything.
    fn wants(&self, _at: OsuPointer) -> bool {
        true
    }
    fn put(&mut self, at: OsuPointer, value: PublishValueRef<'_>);
    fn put_cbor(&mut self, at: OsuPointer, write: &mut dyn FnMut(&mut Vec<u8>));
}

/// Internal monomorphizable sink boundary so default projection avoids vtable
/// dispatch and uses single-instruction section masks against `DiffSink`.
pub(super) trait InternalSink {
    fn wants_ptr(&self, at: OsuPointer) -> bool;
    fn wants_any(&self, mask: u64) -> bool;
    fn emit_value(&mut self, at: OsuPointer, value: PublishValueRef<'_>);
    fn emit_cbor<F: FnMut(&mut Vec<u8>)>(&mut self, at: OsuPointer, write: F);
}

pub(super) struct DynSink<'a>(pub(super) &'a mut dyn ProjectionSink);

impl InternalSink for DynSink<'_> {
    #[inline]
    fn wants_ptr(&self, at: OsuPointer) -> bool {
        self.0.wants(at)
    }
    #[inline]
    fn wants_any(&self, _mask: u64) -> bool {
        true
    }
    #[inline]
    fn emit_value(&mut self, at: OsuPointer, value: PublishValueRef<'_>) {
        self.0.put(at, value);
    }
    #[inline]
    fn emit_cbor<F: FnMut(&mut Vec<u8>)>(&mut self, at: OsuPointer, mut write: F) {
        self.0.put_cbor(at, &mut write);
    }
}

#[derive(Default)]
struct LastValue {
    valid: bool,
    kind: u8,
    scalar: u64,
    bytes: Vec<u8>,
}

pub struct LastValues {
    values: Vec<LastValue>,
    scratch: Vec<u8>,
}
impl Default for LastValues {
    fn default() -> Self {
        Self {
            values: (0..OsuPointer::ALL.len())
                .map(|_| LastValue::default())
                .collect(),
            scratch: Vec::new(),
        }
    }
}
impl LastValues {
    /// Refused batches must be retried, not mistaken for committed values.
    pub(crate) fn invalidate(&mut self) {
        for value in &mut self.values {
            value.valid = false;
        }
    }
}

pub struct DiffSink<'a> {
    last: &'a mut LastValues,
    writer: &'a mut PublishBatchWriter,
    dirty: super::dirty::Dirty,
}
impl<'a> DiffSink<'a> {
    pub fn new(last: &'a mut LastValues, writer: &'a mut PublishBatchWriter) -> Self {
        Self::filtered(last, writer, super::dirty::Dirty::ALL)
    }
    pub(crate) fn filtered(
        last: &'a mut LastValues,
        writer: &'a mut PublishBatchWriter,
        dirty: super::dirty::Dirty,
    ) -> Self {
        Self {
            last,
            writer,
            dirty,
        }
    }
    #[inline]
    fn put_checked(&mut self, at: OsuPointer, value: PublishValueRef<'_>) {
        let last = &mut self.last.values[at as usize];
        match value {
            PublishValueRef::Null => {
                if last.valid && last.kind == 0 && last.scalar == 0 {
                    return;
                }
                last.valid = true;
                last.kind = 0;
                last.scalar = 0;
            }
            PublishValueRef::Bool(v) => {
                let scalar = u64::from(v);
                if last.valid && last.kind == 1 && last.scalar == scalar {
                    return;
                }
                last.valid = true;
                last.kind = 1;
                last.scalar = scalar;
            }
            PublishValueRef::I64(v) => {
                let scalar = v as u64;
                if last.valid && last.kind == 2 && last.scalar == scalar {
                    return;
                }
                last.valid = true;
                last.kind = 2;
                last.scalar = scalar;
            }
            PublishValueRef::U64(v) => {
                if last.valid && last.kind == 3 && last.scalar == v {
                    return;
                }
                last.valid = true;
                last.kind = 3;
                last.scalar = v;
            }
            PublishValueRef::F64(v) => {
                let scalar = v.to_bits();
                if last.valid && last.kind == 4 && last.scalar == scalar {
                    return;
                }
                last.valid = true;
                last.kind = 4;
                last.scalar = scalar;
            }
            PublishValueRef::String(v) => {
                let bytes = v.as_bytes();
                if last.valid && last.kind == 5 && last.bytes.as_slice() == bytes {
                    return;
                }
                last.valid = true;
                last.kind = 5;
                last.scalar = 0;
                last.bytes.clear();
                last.bytes.extend_from_slice(bytes);
            }
            PublishValueRef::Bytes(bytes) => {
                if last.valid && last.kind == 6 && last.bytes.as_slice() == bytes {
                    return;
                }
                last.valid = true;
                last.kind = 6;
                last.scalar = 0;
                last.bytes.clear();
                last.bytes.extend_from_slice(bytes);
            }
            PublishValueRef::Cbor(bytes) => {
                if last.valid && last.kind == 7 && last.bytes.as_slice() == bytes {
                    return;
                }
                last.valid = true;
                last.kind = 7;
                last.scalar = 0;
                last.bytes.clear();
                last.bytes.extend_from_slice(bytes);
            }
            PublishValueRef::ResourceRef(bytes) => {
                if last.valid && last.kind == 8 && last.bytes.as_slice() == bytes {
                    return;
                }
                last.valid = true;
                last.kind = 8;
                last.scalar = 0;
                last.bytes.clear();
                last.bytes.extend_from_slice(bytes);
            }
            PublishValueRef::TreeRef(bytes) => {
                if last.valid && last.kind == 9 && last.bytes.as_slice() == bytes {
                    return;
                }
                last.valid = true;
                last.kind = 9;
                last.scalar = 0;
                last.bytes.clear();
                last.bytes.extend_from_slice(bytes);
            }
        }
        self.writer.push(at.ns(), at.pointer(), value);
    }
}
impl InternalSink for DiffSink<'_> {
    #[inline]
    fn wants_ptr(&self, at: OsuPointer) -> bool {
        self.dirty.contains(at)
    }
    #[inline]
    fn wants_any(&self, mask: u64) -> bool {
        self.dirty.intersects(mask)
    }
    #[inline]
    fn emit_value(&mut self, at: OsuPointer, value: PublishValueRef<'_>) {
        if !self.dirty.contains(at) {
            return;
        }
        self.put_checked(at, value);
    }
    #[inline]
    fn emit_cbor<F: FnMut(&mut Vec<u8>)>(&mut self, at: OsuPointer, mut write: F) {
        if !self.dirty.contains(at) {
            return;
        }
        let LastValues { values, scratch } = &mut *self.last;
        scratch.clear();
        write(scratch);
        let last = &mut values[at as usize];
        if last.valid && last.kind == 7 && last.bytes.as_slice() == scratch.as_slice() {
            return;
        }
        last.valid = true;
        last.kind = 7;
        last.scalar = 0;
        last.bytes.clear();
        last.bytes.extend_from_slice(scratch);
        self.writer
            .push(at.ns(), at.pointer(), PublishValueRef::Cbor(scratch));
    }
}
impl ProjectionSink for DiffSink<'_> {
    fn wants(&self, at: OsuPointer) -> bool {
        self.dirty.contains(at)
    }
    fn put(&mut self, at: OsuPointer, value: PublishValueRef<'_>) {
        InternalSink::emit_value(self, at, value);
    }
    fn put_cbor(&mut self, at: OsuPointer, write: &mut dyn FnMut(&mut Vec<u8>)) {
        InternalSink::emit_cbor(self, at, write);
    }
}
