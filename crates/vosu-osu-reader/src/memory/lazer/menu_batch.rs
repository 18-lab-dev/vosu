//! Batched full [`MemoryReader::menu`] read: each pointer level's independent fields share
//! one native batch. `None` defers to the sequential decoder (see `batch.rs`).
use super::resolver::list_shape;
use super::*;

/// Beatmap files the batched menu read decodes; a list of pointer slots this long fills one
/// batched list read.
pub(super) const BATCHED_MENU_FILES: usize = BATCHED_LIST_BYTES / 8;

/// A managed string: its object and the page-clamped head (`Self::request`) read next.
struct Text {
    object: usize,
    address: usize,
    head: [u8; STRING_HEAD],
    len: usize,
}

impl Text {
    const fn empty() -> Self {
        Self {
            object: 0,
            address: 0,
            head: [0; STRING_HEAD],
            len: 0,
        }
    }
    fn from_object(memory: &LazerMemory, object: usize) -> Option<Self> {
        let (address, len) = if object == 0 {
            (0, 0)
        } else {
            memory.string_head_span(object)?
        };
        Some(Self {
            object,
            address,
            head: [0; STRING_HEAD],
            len,
        })
    }
    fn new(memory: &LazerMemory, pointer: &[u8; 8]) -> Option<Self> {
        Self::from_object(memory, le_pointer(pointer)?)
    }
    fn request(&mut self) -> Option<ReadRequest<'_>> {
        (self.object != 0).then(|| ReadRequest::new(self.address, &mut self.head[..self.len]))
    }
    fn decode(&self, memory: &LazerMemory) -> Option<String> {
        if self.object == 0 {
            return Some(String::new());
        }
        memory.string_from_head(self.object, &self.head[..self.len])
    }
}

fn le_f32(bytes: &[u8; 4]) -> f64 {
    f32::from_le_bytes(*bytes) as f64
}

impl LazerMemory {
    /// Reads independent requests as one native batch, in address order so the Windows
    /// backend can merge neighbouring fields.
    fn read_sorted(&self, requests: &mut [ReadRequest<'_>]) -> Option<()> {
        requests.sort_unstable_by_key(|request| request.address);
        match requests {
            [] => Some(()),
            [request] => self.process.read_exact(request.address, request.dst).ok(),
            requests => self.process.read_many(requests).ok(),
        }
    }

    /// `menu(previous)` from `current_beatmap` on, as the sequential decoder reads it.
    pub(super) fn menu_full_batched(&self, previous: &str) -> Option<MemoryRead<Menu>> {
        if self.process.pointer_size() != 8 || usize::BITS != 64 {
            return None;
        }
        let w = &self
            .offsets
            .osu_game_beatmaps_working_beatmap_cache_beatmap_manager_working_beatmap;
        let beatmap = self.root(GameRoot::Beatmap).ok()?;
        let ruleset = self.root(GameRoot::Ruleset).ok()?;

        let [working, ruleset_info] = pointers(read_fixed(
            &self.process,
            [
                Some(add(beatmap, 0x20).ok()?),
                Some(add(ruleset, 0x20).ok()?),
            ],
        )?)?;

        let (mut info, mut set, mut gamemode) = ([0u8; 8], [0u8; 8], [0u8; 4]);
        self.read_sorted(&mut [
            ReadRequest::new(add(working, w.beatmap_info).ok()?, &mut info),
            ReadRequest::new(add(working, w.beatmap_set_info).ok()?, &mut set),
            ReadRequest::new(
                add(
                    ruleset_info,
                    self.offsets
                        .osu_game_rulesets_ruleset_info
                        .online_id_k_backing_field,
                )
                .ok()?,
                &mut gamemode,
            ),
        ])?;
        let (info, set) = (le_pointer(&info)?, le_pointer(&set)?);
        let gamemode = le_i32(&gamemode) as i64;
        if info == 0 {
            return Some(no_beatmap_menu(gamemode, lazer_ranked_status(0)));
        }
        self.menu_full_from(info, set, gamemode, previous)
    }

    /// [`Self::menu_full_batched`] from a carried [`BeatmapHead`], skipping Level 1 when
    /// `gamemode_and_screen_batched` already read the beatmap/set fields in the same batch.
    pub(super) fn menu_full_from_head(
        &self,
        head: BeatmapHead,
        gamemode: i64,
        previous: &str,
    ) -> Option<MemoryRead<Menu>> {
        if let Some(full) = head.full {
            return self.menu_full_after_head(
                head.status,
                head.hash,
                full,
                gamemode,
                previous,
            );
        }
        self.menu_full_from(head.info, head.set, gamemode, previous)
    }

    /// [`Self::menu_full_batched`] from a non-null beatmap info and its set, as
    /// `current_beatmap` reads them, and the gamemode `read_gamemode` returns.
    pub(super) fn menu_full_from(
        &self,
        info: usize,
        set: usize,
        gamemode: i64,
        previous: &str,
    ) -> Option<MemoryRead<Menu>> {
        if self.process.pointer_size() != 8 || usize::BITS != 64 {
            return None;
        }
        let b = &self.offsets.osu_game_beatmaps_beatmap_info;
        let (mut status, mut map_id, mut object_count, mut set_id) =
            ([0u8; 4], [0u8; 4], [0u8; 4], [0u8; 4]);
        let (mut md5, mut metadata, mut difficulty, mut file_hash, mut difficulty_name, mut files) =
            ([0u8; 8], [0u8; 8], [0u8; 8], [0u8; 8], [0u8; 8], [0u8; 8]);
        {
            let set_online_id = self
                .offsets
                .osu_game_beatmaps_beatmap_set_info
                .online_id_k_backing_field;
            let mut requests: [ReadRequest<'_>; 10] = [
                ReadRequest::new(add(info, b.status_int_k_backing_field).ok()?, &mut status),
                ReadRequest::new(add(info, b.md5_hash_k_backing_field).ok()?, &mut md5),
                ReadRequest::new(add(info, b.metadata_k_backing_field).ok()?, &mut metadata),
                ReadRequest::new(
                    add(info, b.difficulty_k_backing_field).ok()?,
                    &mut difficulty,
                ),
                ReadRequest::new(add(info, b.hash_k_backing_field).ok()?, &mut file_hash),
                ReadRequest::new(
                    add(info, b.difficulty_name_k_backing_field).ok()?,
                    &mut difficulty_name,
                ),
                ReadRequest::new(add(info, b.online_id_k_backing_field).ok()?, &mut map_id),
                ReadRequest::new(
                    add(info, b.total_object_count_k_backing_field).ok()?,
                    &mut object_count,
                ),
                ReadRequest::new(add(set, set_online_id).ok()?, &mut set_id),
                // `beatmap_files` reads nothing for a null set.
                if set != 0 {
                    ReadRequest::new(add(set, 0x20).ok()?, &mut files)
                } else {
                    ReadRequest::new(0, &mut [])
                },
            ];
            let count = if set != 0 { 10 } else { 9 };
            self.read_sorted(&mut requests[..count])?;
        }
        self.menu_full_after_head(
            le_i32(&status),
            le_pointer(&md5)?,
            BeatmapHeadFields {
                metadata: le_pointer(&metadata)?,
                difficulty: le_pointer(&difficulty)?,
                file_hash: le_pointer(&file_hash)?,
                difficulty_name: le_pointer(&difficulty_name)?,
                map_id,
                object_count,
                set_id,
                files: le_pointer(&files)?,
            },
            gamemode,
            previous,
        )
    }

    fn menu_full_after_head(
        &self,
        raw_status: i32,
        md5_object: usize,
        head: BeatmapHeadFields,
        gamemode: i64,
        previous: &str,
    ) -> Option<MemoryRead<Menu>> {
        if self.process.pointer_size() != 8 || usize::BITS != 64 {
            return None;
        }
        let m = &self.offsets.osu_game_beatmaps_beatmap_metadata;
        let d = &self.offsets.osu_game_beatmaps_beatmap_difficulty;
        let ranked_status = lazer_ranked_status(raw_status);
        let BeatmapHeadFields {
            metadata,
            difficulty,
            file_hash: file_hash_obj,
            difficulty_name: diff_name_obj,
            map_id,
            object_count,
            set_id,
            files,
        } = head;

        let mut md5 = Text::from_object(self, md5_object)?;
        let mut file_hash = Text::from_object(self, file_hash_obj)?;
        let mut difficulty_name = Text::from_object(self, diff_name_obj)?;
        let mut fields = [[0u8; 8]; 7];
        let mut floats = [[0u8; 4]; 4];
        let mut header = [0u8; 12];
        {
            let [
                author,
                audio,
                background,
                artist,
                artist_unicode,
                title,
                title_unicode,
            ] = &mut fields;
            let [approach_rate, circle_size, drain_rate, overall_difficulty] = &mut floats;
            let mut requests: [ReadRequest<'_>; 15] =
                std::array::from_fn(|_| ReadRequest::new(0, &mut []));
            let mut count = 0;
            for req in [md5.request(), file_hash.request(), difficulty_name.request()]
                .into_iter()
                .flatten()
            {
                requests[count] = req;
                count += 1;
            }
            for (offset, dst) in [
                (m.author_k_backing_field, author),
                (m.audio_file_k_backing_field, audio),
                (m.background_file_k_backing_field, background),
                (m.artist_k_backing_field, artist),
                (m.artist_unicode_k_backing_field, artist_unicode),
                (m.title_k_backing_field, title),
                (m.title_unicode_k_backing_field, title_unicode),
            ] {
                requests[count] = ReadRequest::new(add(metadata, offset).ok()?, dst);
                count += 1;
            }
            for (offset, dst) in [
                (d.approach_rate_k_backing_field, approach_rate),
                (d.circle_size_k_backing_field, circle_size),
                (d.drain_rate_k_backing_field, drain_rate),
                (d.overall_difficulty_k_backing_field, overall_difficulty),
            ] {
                requests[count] = ReadRequest::new(add(difficulty, offset).ok()?, dst);
                count += 1;
            }
            if files != 0 {
                requests[count] = ReadRequest::new(add(files, 8).ok()?, &mut header);
                count += 1;
            }
            self.read_sorted(&mut requests[..count])?;
        }
        let hash = md5.decode(self)?;
        if hash == previous {
            return Some(Ok(ReadStatus::Ready(Menu::Checksum(MenuChecksum {
                gamemode,
                ranked_status,
            }))));
        }
        let filename = lazer_path(&file_hash.decode(self)?).ok()?;
        if filename.is_empty() {
            return Some(no_beatmap_menu(gamemode, ranked_status));
        }
        let author = le_pointer(&fields[0])?;
        if author == 0 {
            return None;
        }
        let (size, items) = if files == 0 {
            (0, 0)
        } else {
            list_shape(
                files,
                le_i32(&header[8..]),
                u64::from_le_bytes(header[..8].try_into().unwrap()),
            )
            .ok()?
        };
        // Per-file buffers are allocated up front; larger (or corrupt) lists take the
        // sequential decoder, which reads one file at a time.
        if size > BATCHED_MENU_FILES {
            return None;
        }

        const SMALL_FILES: usize = 8;
        let mut username = [0u8; 8];
        let mut texts: [Text; 6] = [
            Text::new(self, &fields[1])?,
            Text::new(self, &fields[2])?,
            Text::new(self, &fields[3])?,
            Text::new(self, &fields[4])?,
            Text::new(self, &fields[5])?,
            Text::new(self, &fields[6])?,
        ];
        let mut slots_small = [0u8; SMALL_FILES * 8];
        let mut slots_vec = if size > SMALL_FILES {
            vec![0u8; size * 8]
        } else {
            Vec::new()
        };
        let slots: &mut [u8] = if size <= SMALL_FILES {
            &mut slots_small[..size * 8]
        } else {
            &mut slots_vec
        };
        {
            let mut requests: [ReadRequest<'_>; 8] =
                std::array::from_fn(|_| ReadRequest::new(0, &mut []));
            let mut count = 0;
            requests[count] = ReadRequest::new(
                add(
                    author,
                    self.offsets
                        .osu_game_models_realm_user
                        .username_k_backing_field,
                )
                .ok()?,
                &mut username,
            );
            count += 1;
            for req in texts.iter_mut().filter_map(Text::request) {
                requests[count] = req;
                count += 1;
            }
            if size != 0 {
                requests[count] = ReadRequest::new(items, slots);
                count += 1;
            }
            self.read_sorted(&mut requests[..count])?;
        }

        // Each file entry holds its realm file at +0x18 and its name at +0x20.
        let mut creator = Text::new(self, &username)?;
        let file_map = if size <= SMALL_FILES {
            let mut entries = [[0u8; 16]; SMALL_FILES];
            {
                let mut requests: [ReadRequest<'_>; SMALL_FILES + 1] =
                    std::array::from_fn(|_| ReadRequest::new(0, &mut []));
                let mut count = 0;
                if let Some(req) = creator.request() {
                    requests[count] = req;
                    count += 1;
                }
                for (slot, entry) in slots.chunks_exact(8).zip(entries[..size].iter_mut()) {
                    let current = le_pointer(slot)?;
                    if current == 0 {
                        return None;
                    }
                    requests[count] = ReadRequest::new(add(current, 0x18).ok()?, entry);
                    count += 1;
                }
                self.read_sorted(&mut requests[..count])?;
            }
            let mut names: [Text; SMALL_FILES] = std::array::from_fn(|_| Text::empty());
            let mut realm_hashes = [[0u8; 8]; SMALL_FILES];
            {
                let mut requests: [ReadRequest<'_>; SMALL_FILES * 2] =
                    std::array::from_fn(|_| ReadRequest::new(0, &mut []));
                let mut count = 0;
                for ((entry, name), hash) in entries[..size]
                    .iter()
                    .zip(names[..size].iter_mut())
                    .zip(realm_hashes[..size].iter_mut())
                {
                    let realm = le_pointer(&entry[..8])?;
                    if realm == 0 {
                        return None;
                    }
                    *name = Text::new(self, entry[8..].try_into().unwrap())?;
                    requests[count] = ReadRequest::new(add(realm, 0x18).ok()?, hash);
                    count += 1;
                }
                for req in names[..size].iter_mut().filter_map(Text::request) {
                    requests[count] = req;
                    count += 1;
                }
                self.read_sorted(&mut requests[..count])?;
            }
            let mut hashes: [Text; SMALL_FILES] = std::array::from_fn(|_| Text::empty());
            for (slot, pointer) in hashes[..size].iter_mut().zip(&realm_hashes[..size]) {
                *slot = Text::new(self, pointer)?;
            }
            {
                let mut requests: [ReadRequest<'_>; SMALL_FILES] =
                    std::array::from_fn(|_| ReadRequest::new(0, &mut []));
                let mut count = 0;
                for req in hashes[..size].iter_mut().filter_map(Text::request) {
                    requests[count] = req;
                    count += 1;
                }
                self.read_sorted(&mut requests[..count])?;
            }
            let mut file_map = IndexMap::with_capacity(size);
            for (name, hash) in names[..size].iter().zip(&hashes[..size]) {
                file_map.insert(name.decode(self)?, hash.decode(self)?);
            }
            file_map
        } else {
            let mut entries = vec![[0u8; 16]; size];
            {
                let mut requests = Vec::with_capacity(size + 1);
                requests.extend(creator.request());
                for (slot, entry) in slots.chunks_exact(8).zip(entries.iter_mut()) {
                    let current = le_pointer(slot)?;
                    if current == 0 {
                        return None;
                    }
                    requests.push(ReadRequest::new(add(current, 0x18).ok()?, entry));
                }
                self.read_sorted(&mut requests)?;
            }

            let mut names = Vec::with_capacity(size);
            let mut realm_hashes = vec![[0u8; 8]; size];
            {
                let mut requests = Vec::with_capacity(2 * size);
                for entry in &entries {
                    let realm = le_pointer(&entry[..8])?;
                    if realm == 0 {
                        return None;
                    }
                    names.push(Text::new(self, entry[8..].try_into().unwrap())?);
                }
                for (entry, hash) in entries.iter().zip(realm_hashes.iter_mut()) {
                    requests.push(ReadRequest::new(
                        add(le_pointer(&entry[..8])?, 0x18).ok()?,
                        hash,
                    ));
                }
                requests.extend(names.iter_mut().filter_map(Text::request));
                self.read_sorted(&mut requests)?;
            }
            let mut hashes = realm_hashes
                .iter()
                .map(|pointer| Text::new(self, pointer))
                .collect::<Option<Vec<_>>>()?;
            {
                let mut requests = hashes
                    .iter_mut()
                    .filter_map(Text::request)
                    .collect::<Vec<_>>();
                self.read_sorted(&mut requests)?;
            }
            let mut file_map = IndexMap::with_capacity(size);
            for (name, hash) in names.iter().zip(&hashes) {
                file_map.insert(name.decode(self)?, hash.decode(self)?);
            }
            file_map
        };

        let creator = creator.decode(self)?;
        let [
            audio_name,
            background_name,
            artist,
            artist_original,
            title,
            title_original,
        ] = [0, 1, 2, 3, 4, 5].map(|index| texts[index].decode(self));
        let (audio_name, background_name) = (audio_name?, background_name?);
        let audio_hash = file_map.get(&audio_name).map(String::as_str).unwrap_or("");
        let background_hash = file_map
            .get(&background_name)
            .map(String::as_str)
            .unwrap_or("");
        Some(Ok(ReadStatus::Ready(Menu::Full(MenuFull {
            gamemode,
            checksum: hash,
            filename,
            plays: 0,
            artist: artist?,
            artist_original: artist_original?,
            title: title?,
            title_original: title_original?,
            ar: le_f32(&floats[0]),
            cs: le_f32(&floats[1]),
            hp: le_f32(&floats[2]),
            od: le_f32(&floats[3]),
            audio_filename: lazer_path(audio_hash).ok()?,
            audio_file_mimetype: mime(&audio_name),
            background_filename: lazer_path(background_hash).ok()?,
            background_file_mimetype: mime(&background_name),
            folder: String::new(),
            creator,
            difficulty: difficulty_name.decode(self)?,
            map_id: le_i32(&map_id) as i64,
            set_id: le_i32(&set_id) as i64,
            ranked_status,
            object_count: le_i32(&object_count) as i64,
            resources: Some(Arc::new(vosu_osu_model::memory::BeatmapResources {
                files: file_map,
                audio_name,
                background_name,
            })),
        }))))
    }
}
