//! Batched osu!stable leaderboard reader (split out of `batched.rs` for file-length discipline).
use super::*;

impl StableMemory {
    pub(in super::super) fn leaderboard_batched(&mut self, mode: i64) -> MemoryRead<Leaderboard> {
        let r = self.ruleset()?;
        let (base, addr) = match self.capture.leaderboard.take() {
            Some(prefetched) => prefetched,
            None => {
                let mut base_holder = Span::<0x78, 4>::new();
                self.read_batch([base_holder.request(r)?])?;
                let base = base_holder.ptr(0x78);
                if base == 0 {
                    (0, 0)
                } else {
                    let mut addr_holder = Span::<0x24, 4>::new();
                    self.read_batch([addr_holder.request(base)?])?;
                    (base, addr_holder.ptr(0x24))
                }
            }
        };
        if base == 0 || addr == 0 {
            return Ok(ReadStatus::Ready((false, None, vec![])));
        }
        // List at +4, current player at +0x10.
        let mut board = Span::<4, 0x10>::new();
        self.read_batch([board.request(addr)?])?;
        let (list, current) = (board.ptr(4), board.ptr(0x10));
        // Items at +4, size at +0xc.
        let mut current_fields = PlayerSpan::new();
        let mut list_fields = Span::<4, 0xc>::new();
        self.read_batch([current_fields.request(current)?, list_fields.request(list)?])?;
        let raw_n = list_fields.i32(0xc);
        if !(0..=MAX_LEADERBOARD_PLAYERS as i64).contains(&raw_n) {
            return Err(MemoryError::Corrupt {
                context: "leaderboard",
                address: list,
                message: "invalid count",
            });
        }
        let n = raw_n as usize;
        let items = list_fields.ptr(4);
        let items_address = if n == 0 {
            0
        } else {
            self.add(items, LEADER_START)?
        };
        let current_entry = current_fields.ptr(0x20);
        let mut visible = Span::<0x20, 1>::new();
        let mut item_bytes = [0u8; 4 * MAX_LEADERBOARD_PLAYERS];
        let mut current_score = ScoreSpan::new();
        self.read_batch(
            [
                Some(visible.request(current_fields.ptr(0x24))?),
                (n != 0).then(|| ReadRequest::new(items_address, &mut item_bytes[..4 * n])),
                (current_entry != 0)
                    .then(|| current_score.request(current_entry))
                    .transpose()?,
            ]
            .into_iter()
            .flatten(),
        )?;

        if item_bytes[..4 * n]
            .chunks_exact(4)
            .all(|pointer| u32::from_le_bytes(pointer.try_into().unwrap()) as usize == current)
        {
            if current_entry == 0 {
                return Ok(ReadStatus::Ready((visible.u8(0x20) != 0, None, Vec::new())));
            }
            let mut mod_span = ModSpan::new();
            let mut user_id_span = Span::<0x70, 4>::new();
            let mut name_slot = StringSlot::new(current_fields.ptr(8))?;
            let user = current_score.ptr(0x48);
            {
                let mut requests: [ReadRequest<'_>; 3] =
                    std::array::from_fn(|_| ReadRequest::new(0, &mut []));
                let mut count = 0;
                requests[count] = mod_span.request(current_score.ptr(0x1c))?;
                count += 1;
                if user != 0 {
                    requests[count] = user_id_span.request(user)?;
                    count += 1;
                }
                if let Some(req) = name_slot.request() {
                    requests[count] = req;
                    count += 1;
                }
                self.read_requests(&mut requests[..count])?;
            }
            self.finish_strings(std::slice::from_mut(&mut name_slot))?;
            let user_id = if user == 0 {
                0
            } else {
                user_id_span.i32(0x70)
            };
            let current_player = player(
                mode,
                &current_fields,
                &current_score,
                &mod_span,
                user_id,
                name_slot.decode()?,
            );
            let mut out = Vec::with_capacity(n);
            let mut name_bytes = 0usize;
            for _ in 0..n {
                name_bytes = name_bytes.saturating_add(current_player.name.len());
                if name_bytes > MAX_LEADERBOARD_NAME_BYTES {
                    return Err(MemoryError::Corrupt {
                        context: "leaderboard",
                        address: items_address,
                        message: "aggregate name budget exceeded",
                    });
                }
                out.push(current_player.clone());
            }
            return Ok(ReadStatus::Ready((
                visible.u8(0x20) != 0,
                Some(current_player),
                out,
            )));
        }

        let mut fields = (0..n).map(|_| PlayerSpan::new()).collect::<Vec<_>>();
        let mut requests = fields
            .iter_mut()
            .zip(item_bytes.chunks_exact(4))
            .map(|(span, pointer)| {
                span.request(u32::from_le_bytes(pointer.try_into().unwrap()) as usize)
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.read_requests(&mut requests)?;
        drop(requests);
        // The sequential reader stops at the first entry without a score.
        let used = fields
            .iter()
            .position(|span| span.ptr(0x20) == 0)
            .unwrap_or(n);
        let mut scores = (0..used).map(|_| ScoreSpan::new()).collect::<Vec<_>>();
        let mut requests = scores
            .iter_mut()
            .zip(&fields)
            .map(|(score, span)| score.request(span.ptr(0x20)))
            .collect::<Result<Vec<_>, _>>()?;
        self.read_requests(&mut requests)?;
        drop(requests);

        // Entry 0 is the current player when it has a score; the rest follow the list.
        let entries = (current_entry != 0)
            .then_some((&current_fields, &current_score))
            .into_iter()
            .chain(fields.iter().zip(&scores))
            .collect::<Vec<_>>();
        let mut mod_fields = (0..entries.len())
            .map(|_| ModSpan::new())
            .collect::<Vec<_>>();
        let mut user_ids = (0..entries.len())
            .map(|_| Span::<0x70, 4>::new())
            .collect::<Vec<_>>();
        let mut names = entries
            .iter()
            .map(|(span, _)| StringSlot::new(span.ptr(8)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut requests = Vec::with_capacity(entries.len() * 3);
        for (((_, score), mod_span), (user_id, name)) in entries
            .iter()
            .zip(mod_fields.iter_mut())
            .zip(user_ids.iter_mut().zip(names.iter_mut()))
        {
            requests.push(mod_span.request(score.ptr(0x1c))?);
            let user = score.ptr(0x48);
            if user != 0 {
                requests.push(user_id.request(user)?);
            }
            requests.extend(name.request());
        }
        self.read_requests(&mut requests)?;
        drop(requests);
        self.finish_strings(&mut names)?;

        let mut decoded = Vec::with_capacity(entries.len());
        for (index, (span, score)) in entries.iter().enumerate() {
            let user_id = if score.ptr(0x48) == 0 {
                0
            } else {
                user_ids[index].i32(0x70)
            };
            decoded.push(player(
                mode,
                span,
                score,
                &mod_fields[index],
                user_id,
                names[index].decode()?,
            ));
        }
        let mut decoded = decoded.into_iter();
        let current = if current_entry == 0 {
            None
        } else {
            decoded.next()
        };
        let mut out = Vec::with_capacity(used);
        let mut name_bytes = 0usize;
        for entry in decoded {
            name_bytes = name_bytes.saturating_add(entry.name.len());
            if name_bytes > MAX_LEADERBOARD_NAME_BYTES {
                return Err(MemoryError::Corrupt {
                    context: "leaderboard",
                    address: items_address,
                    message: "aggregate name budget exceeded",
                });
            }
            out.push(entry);
        }
        Ok(ReadStatus::Ready((visible.u8(0x20) != 0, current, out)))
    }
}
