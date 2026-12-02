//! Batched osu!stable settings reader (split out of `batched.rs` for file-length discipline).
use super::*;
use crate::memory::Scratch;

/// Stack fast-path ceiling for config/binding position counts; larger sets spill to `Vec`.
const SMALL_ENTRIES: usize = 8;

impl StableMemory {
    pub(in super::super) fn settings_batched(&mut self) -> MemoryRead<Settings> {
        let (cp, bp, prefetched_items) = match self.capture.settings.take() {
            Some(prefetched) => (prefetched.config, prefetched.bindings, prefetched.items),
            None => {
                let (mut config_holder, mut bindings_holder) = (Word::new(), Word::new());
                self.read_batch([
                    config_holder.request(self.patterns.configuration_addr)?,
                    bindings_holder.request(self.patterns.bindings_addr)?,
                ])?;
                let (mut config_word, mut bindings_word) = (Word::new(), Word::new());
                self.read_batch([
                    config_word.request(config_holder.ptr(0))?,
                    bindings_word.request(bindings_holder.ptr(0))?,
                ])?;
                (config_word.ptr(0), bindings_word.ptr(0), None)
            }
        };
        if cp == 0 || bp == 0 {
            return self.not_ready();
        }
        let mut items_valid = prefetched_items.is_some();
        if cp != self.config_identity || self.config_positions.is_empty() {
            self.config_positions = self.setting_positions(cp, true)?;
            self.config_identity = cp;
            items_valid = false;
        }
        if bp != self.binding_identity || self.binding_positions.is_empty() {
            self.binding_positions = self.setting_positions(bp, false)?;
            self.binding_identity = bp;
            items_valid = false;
        }

        let (config_items_ptr, binding_items_ptr) = match (items_valid, prefetched_items) {
            (true, Some(items)) => items,
            _ => {
                let (mut config_items, mut binding_items) =
                    (Span::<8, 4>::new(), Span::<8, 4>::new());
                self.read_batch(
                    [
                        (!self.config_positions.is_empty())
                            .then(|| config_items.request(cp))
                            .transpose()?,
                        (!self.binding_positions.is_empty())
                            .then(|| binding_items.request(bp))
                            .transpose()?,
                    ]
                    .into_iter()
                    .flatten(),
                )?;
                (config_items.ptr(8), binding_items.ptr(8))
            }
        };

        let config_len = self.config_positions.len();
        let binding_len = self.binding_positions.len();
        let mut config_records = Scratch::new(
            config_len,
            || [[0; 16]; SMALL_ENTRIES],
            || vec![[0; 16]; config_len],
        );
        let mut binding_records = Scratch::new(
            binding_len,
            || [[0; 16]; SMALL_ENTRIES],
            || vec![[0; 16]; binding_len],
        );
        let config_records = config_records.as_mut_slice();
        let binding_records = binding_records.as_mut_slice();
        self.read_setting_records(
            config_items_ptr,
            binding_items_ptr,
            config_records,
            binding_records,
        )?;
        let mut keys = Scratch::new(
            config_len,
            || std::array::from_fn::<_, SMALL_ENTRIES, _>(|_| StringSlot::empty()),
            || {
                (0..config_len)
                    .map(|_| StringSlot::empty())
                    .collect::<Vec<_>>()
            },
        );
        let keys = keys.as_mut_slice();
        for (slot, record) in keys.iter_mut().zip(config_records.iter()) {
            *slot = StringSlot::new(u32::from_le_bytes(record[..4].try_into().unwrap()) as usize)?;
        }
        let value = Span::<4, 0xc>::new();
        let mut values = Scratch::new(
            config_len,
            || [value; SMALL_ENTRIES],
            || vec![value; config_len],
        );
        let values = values.as_mut_slice();
        {
            let mut requests = Scratch::new(
                config_len * 2,
                || {
                    std::array::from_fn::<_, { SMALL_ENTRIES * 2 }, _>(|_| {
                        ReadRequest::new(0, &mut [])
                    })
                },
                || {
                    (0..config_len * 2)
                        .map(|_| ReadRequest::new(0, &mut []))
                        .collect::<Vec<_>>()
                },
            );
            let requests = requests.as_mut_slice();
            let mut count = 0;
            for ((record, key), value) in config_records
                .iter()
                .zip(keys.iter_mut())
                .zip(values.iter_mut())
            {
                if let Some(request) = key.request() {
                    requests[count] = request;
                    count += 1;
                }
                requests[count] =
                    value.request(u32::from_le_bytes(record[4..8].try_into().unwrap()) as usize)?;
                count += 1;
            }
            self.read_requests(&mut requests[..count])?;
        }
        self.finish_strings(keys)?;
        self.decode_settings_records(keys, values, binding_records)
    }

    fn read_setting_records(
        &self,
        config_items: usize,
        binding_items: usize,
        config_records: &mut [[u8; 16]],
        binding_records: &mut [[u8; 16]],
    ) -> Result<(), MemoryError> {
        let total = config_records.len() + binding_records.len();
        let mut requests = Scratch::new(
            total,
            || std::array::from_fn::<_, PACKED_REQUESTS, _>(|_| ReadRequest::new(0, &mut [])),
            || {
                (0..total)
                    .map(|_| ReadRequest::new(0, &mut []))
                    .collect::<Vec<_>>()
            },
        );
        let requests = requests.as_mut_slice();
        for ((items, position, record), request) in self
            .config_positions
            .iter()
            .zip(config_records)
            .map(|(position, record)| (config_items, position, record))
            .chain(
                self.binding_positions
                    .iter()
                    .zip(binding_records)
                    .map(|(position, record)| (binding_items, position, record)),
            )
            .zip(requests.iter_mut())
        {
            *request = ReadRequest::new(self.add(items, 8 + 0x10 * position)?, record);
        }
        self.read_requests(requests)
    }

    fn decode_settings_records(
        &mut self,
        keys: &[StringSlot],
        values: &[Span<4, 0xc>],
        binding_records: &[[u8; 16]],
    ) -> MemoryRead<Settings> {
        let mut out = IndexMap::with_capacity(keys.len() + binding_records.len() + 1);
        let mut candidates_small = [("", "", 0usize); SMALL_ENTRIES];
        let mut candidates_vec: Vec<(&'static str, &'static str, usize)> = Vec::new();
        let mut count = 0usize;
        let mut has_bstring = false;
        let use_small = keys.len() <= SMALL_ENTRIES;
        if !use_small {
            candidates_vec.reserve(keys.len());
        }
        for (index, key) in keys.iter().enumerate() {
            // Unreadable or unknown keys are skipped, as `config_values` skips them.
            let Ok(bytes) = key.utf16_bytes() else {
                continue;
            };
            let Some((_, kind, path)) = CONFIG
                .iter()
                .find(|(name, _, _)| crate::process::eq_utf16le_ascii(bytes, name))
            else {
                continue;
            };
            if matches!(*kind, "bool" | "enum" | "int" | "double" | "bstring") {
                if *kind == "bstring" {
                    has_bstring = true;
                }
                if use_small {
                    candidates_small[count] = (*kind, *path, index);
                    count += 1;
                } else {
                    candidates_vec.push((*kind, *path, index));
                }
            }
        }
        let candidates = if use_small {
            &candidates_small[..count]
        } else {
            &candidates_vec[..]
        };
        if has_bstring {
            let mut texts = candidates
                .iter()
                .map(|(kind, _, index)| {
                    StringSlot::new(if *kind == "bstring" {
                        values[*index].ptr(4)
                    } else {
                        0
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            self.read_batch(texts.iter_mut().filter_map(StringSlot::request))?;
            self.finish_strings(&mut texts)?;
            for ((kind, path, index), text) in candidates.iter().zip(&texts) {
                let value = &values[*index];
                let decoded = match *kind {
                    "bool" => json!(value.u8(0xc) != 0),
                    "enum" => json!(value.i32(0xc) as i32),
                    "int" | "double" => json!(value.f64(4)),
                    _ => {
                        let Ok(text) = text.decode() else {
                            continue;
                        };
                        json!(text)
                    }
                };
                // False, zero, and empty-string settings are valid source values.
                out.insert((*path).into(), decoded);
            }
        } else {
            for &(kind, path, index) in candidates {
                let value = &values[index];
                let decoded = match kind {
                    "bool" => json!(value.u8(0xc) != 0),
                    "enum" => json!(value.i32(0xc) as i32),
                    _ => json!(value.f64(4)),
                };
                out.insert(path.into(), decoded);
            }
        }
        for record in binding_records {
            let key = i32::from_le_bytes(record[0..4].try_into().unwrap());
            let value = i32::from_le_bytes(record[12..16].try_into().unwrap());
            if key == 0 {
                continue;
            }
            if let Some((_, path)) = BINDINGS.iter().find(|(id, _)| *id == key)
                && let Some(name) = key_name(value)
            {
                out.insert((*path).into(), Value::String(name.into()));
            }
        }
        self.apply_mania_speed(&mut out);
        Ok(ReadStatus::Ready(out))
    }
}
