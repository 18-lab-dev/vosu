//! Batched reads for `global` on a non-player screen; see [`MenuGlobal`].
use super::resolver::list_shape;
use super::*;

/// What `global` and its nested `global_precise` read on a non-player screen, read ahead in
/// one native batch per pointer level by [`LazerMemory::prefetch_menu_global`] together with
/// the chains `mp3_length`, `user`, and the ranked-play reader walk later in the capture.
///
/// Each entry holds exactly what its sequential read returns; a failed or undecodable
/// prefetch leaves every entry empty and the sequential reads run as before. Entries live for
/// one capture: `synchronize_capture_config` and `set_resolved_state` clear them.
#[derive(Default)]
pub(super) struct MenuGlobal {
    /// For a non-null multiplayer client: whether `is_connected` is set, and the room.
    pub(super) multi: Option<(bool, usize)>,
    pub(super) chat_status: Option<i64>,
    pub(super) base_path: Option<String>,
    /// The beatmap clock and its decoupled clock's current time (`clock_current_time`).
    pub(super) beatmap_time: Option<(usize, f64)>,
}

/// Game-root chains read alongside `gamemode_and_screen_batched` so `global`, `settings`,
/// `audio_velocity_base`, `mp3_length`, `room`, `ranked_play`, and `user` share Levels 1-3.
pub(super) struct RootPrefetch {
    pub(super) client: usize,
    pub(super) connected: bool,
    pub(super) room: usize,
    pub(super) chat_status: Option<i64>,
    pub(super) base_path: Option<String>,
    pub(super) beatmap_clock: usize,
    pub(super) beatmap_decoupled: usize,
    pub(super) beatmap_time: f64,
    pub(super) beatmap_running: u8,
    pub(super) track: usize,
    pub(super) track_length: Option<f64>,
    pub(super) track_adjustments: usize,
    pub(super) has_clock: bool,
    pub(super) user_state_present: bool,
    pub(super) user: usize,
    pub(super) skin: Option<CapturedSkin>,
    pub(super) room_head: Option<RoomHead>,
    pub(super) ranked_state: usize,
    pub(super) ranked_room: bool,
    pub(super) config_headers: Option<CapturedConfigHeaders>,
    pub(super) audio_array: Option<usize>,
}

impl LazerMemory {
    /// Publishes the shared atomic pointers carried by a [`RootPrefetch`] once the caller's
    /// global batch has committed.
    pub(super) fn commit_root_prefetch_atomics(&self, rp: &RootPrefetch) {
        self.capture_multiplayer_room
            .store(if rp.client == 0 { 0 } else { rp.room }, Ordering::Relaxed);
        if rp.beatmap_decoupled != 0 {
            self.capture_track.store(rp.track, Ordering::Relaxed);
        }
        if rp.ranked_room {
            self.capture_ranked_state
                .store(rp.ranked_state, Ordering::Relaxed);
        }
        if rp.user_state_present {
            self.capture_user.store(rp.user, Ordering::Relaxed);
        }
    }

    /// Commits a [`RootPrefetch`] for a non-player screen, replacing [`Self::prefetch_menu_global`].
    pub(super) fn apply_root_prefetch_for_menu(&mut self, rp: RootPrefetch) {
        self.commit_root_prefetch_atomics(&rp);
        self.menu_global = MenuGlobal {
            multi: (rp.client != 0).then_some((rp.connected, rp.room)),
            chat_status: rp.chat_status,
            base_path: rp.base_path,
            beatmap_time: (rp.beatmap_decoupled != 0)
                .then_some((rp.beatmap_clock, rp.beatmap_time)),
        };
        if rp.track_length.is_some() {
            self.captured_track_length = rp.track_length;
        }
        self.captured_clock = rp.has_clock.then_some(CapturedClock {
            player: 0,
            decoupled: rp.beatmap_decoupled,
            running: rp.beatmap_running,
            track: rp.track,
            audio: rp.track_adjustments,
        });
        self.captured_skin = rp.skin;
        self.captured_room = rp.room_head;
        self.captured_config_headers = rp.config_headers;
        self.captured_audio_array = rp.audio_array;
    }

    /// `(read_gamemode(), get_current_screen())` with every independent `GameRoot` pointer chain
    /// sharing Levels 1-3 so downstream readers (`global`, `menu`, `settings`, `room`,
    /// `ranked_play`, `audio_velocity_base`, `mp3_length`, `user`) avoid redundant syscalls.
    pub(super) fn gamemode_and_screen_batched(
        &self,
    ) -> Option<(i64, usize, Option<BeatmapHead>, RootPrefetch)> {
        if self.process.pointer_size() != 8 || usize::BITS != 64 {
            return None;
        }
        let o = &self.offsets;
        let ruleset = self.root(GameRoot::Ruleset).ok()?;
        let stack = self.root(GameRoot::ScreenStack).ok()?;
        let beatmap = self.root(GameRoot::Beatmap).ok()?;
        let working_offsets =
            &o.osu_game_beatmaps_working_beatmap_cache_beatmap_manager_working_beatmap;
        // `current_beatmap` reads the info/set pair together only in this layout.
        let beatmap = (beatmap != 0
            && working_offsets.beatmap_info.checked_add(8)
                == Some(working_offsets.beatmap_set_info))
        .then_some(beatmap);

        // Optional long-lived roots already loaded by `vtable_check_with_roots`.
        let client = self.root(GameRoot::MultiplayerClient).unwrap_or(0);
        let chat = self.root(GameRoot::ChatOverlay).unwrap_or(0);
        let storage = self.root(GameRoot::Storage).unwrap_or(0);
        let beatmap_clock = self.root(GameRoot::BeatmapClock).unwrap_or(0);
        let api = self.root(GameRoot::Api).unwrap_or(0);
        let skin_manager = self.root(GameRoot::SkinManager).unwrap_or(0);
        let local_cfg = self.root(GameRoot::LocalConfig).unwrap_or(0);
        let framework_cfg = self.root(GameRoot::FrameworkConfig).unwrap_or(0);
        let cache_cfg = self.root(GameRoot::RulesetConfigCache).unwrap_or(0);
        let osu_logo = self.root(GameRoot::OsuLogo).unwrap_or(0);
        let configs_present = local_cfg != 0 && framework_cfg != 0 && cache_cfg != 0;

        let link = |obj: usize, off: usize| (obj != 0).then(|| obj.checked_add(off)).flatten();
        let decoupled_offset = o.osu_game_beatmaps_framed_beatmap_clock.decoupled_track;
        let running_offset = o.osu_framework_timing_decoupling_framed_clock.running;
        let adjustments_offset = o.audio_component.as_ref().map(|c| c.adjustments);
        let skin_current_addr = link(skin_manager, o.osu_game_skinning_skin_manager.current_skin);
        let logo_vis_addr = link(osu_logo, o.osu_game_screens_menu_osu_logo.visualizer);

        // Level 1: pointers directly on the game roots.
        let (mut info, mut list, mut working) = ([0u8; 8], [0u8; 8], [0u8; 8]);
        let (mut connected, mut room, mut chat_state) = ([0u8; 8], [0u8; 8], [0u8; 8]);
        let (mut wrapped, mut beatmap_decoupled, mut user_state) = ([0u8; 8], [0u8; 8], [0u8; 8]);
        let (mut skin_current, mut local_store, mut framework_store, mut cache_dict) =
            ([0u8; 8], [0u8; 8], [0u8; 8], [0u8; 8]);
        let mut visualizer = [0u8; 8];
        {
            let mut stage = Stage::<16>::new();
            stage.push(add(ruleset, 0x20).ok()?, &mut info);
            stage.push(
                add(stack, o.osu_framework_screens_screen_stack.stack).ok()?,
                &mut list,
            );
            if let Some(beatmap) = beatmap {
                stage.push(add(beatmap, 0x20).ok()?, &mut working);
            }
            if client != 0 {
                stage.push(
                    add(
                        client,
                        o.osu_game_online_multiplayer_online_multiplayer_client
                            .is_connected_k_backing_field,
                    )
                    .ok()?,
                    &mut connected,
                );
                stage.push(
                    add(
                        client,
                        o.osu_game_online_multiplayer_multiplayer_client.room,
                    )
                    .ok()?,
                    &mut room,
                );
            }
            if let Some(addr) = link(chat, o.osu_game_overlays_chat_overlay.state) {
                stage.push(addr, &mut chat_state);
            }
            if let Some(addr) = link(
                storage,
                o.osu_game_io_wrapped_storage
                    .underlying_storage_k_backing_field,
            ) {
                stage.push(addr, &mut wrapped);
            }
            if let Some(addr) = link(beatmap_clock, decoupled_offset) {
                stage.push(addr, &mut beatmap_decoupled);
            }
            if let Some(addr) = link(api, o.osu_game_online_api_apiaccess.local_user_state) {
                stage.push(addr, &mut user_state);
            }
            if let Some(addr) = skin_current_addr {
                stage.push(addr, &mut skin_current);
            }
            if configs_present {
                stage.push(add(local_cfg, 0x20).ok()?, &mut local_store);
                stage.push(add(framework_cfg, 0x20).ok()?, &mut framework_store);
                stage.push(
                    add(
                        cache_cfg,
                        o.osu_game_rulesets_ruleset_config_cache.config_cache,
                    )
                    .ok()?,
                    &mut cache_dict,
                );
            }
            if let Some(addr) = logo_vis_addr {
                stage.push(addr, &mut visualizer);
            }
            stage.read(&self.process)?;
        }
        let [info, list, working] = pointers([info, list, working])?;
        if list == 0 {
            return None;
        }
        let [connected, room, chat_state, wrapped, beatmap_decoupled, user_state] =
            pointers([connected, room, chat_state, wrapped, beatmap_decoupled, user_state])?;
        let [skin_current, local_store, framework_store, cache_dict, visualizer] =
            pointers([skin_current, local_store, framework_store, cache_dict, visualizer])?;
        let skin_value_addr = link(skin_current, 0x20);
        let stores_present =
            configs_present && local_store != 0 && framework_store != 0 && cache_dict != 0;
        let audio_array_addr = link(
            visualizer,
            o.osu_game_screens_menu_logo_visualisation
                .frequency_amplitudes,
        );

        // Level 2: values behind Level 1 pointers.
        let (mut gamemode, mut header, mut pair) = ([0u8; 4], [0u8; 12], [0u8; 16]);
        let (mut connected_value, mut chat_status, mut base_path) = ([0u8; 1], [0u8; 4], [0u8; 8]);
        let (mut beatmap_time, mut track, mut beatmap_running) = ([0u8; 8], [0u8; 8], [0u8; 1]);
        let (mut user_bindable, mut ranked_state) = ([0u8; 8], [0u8; 8]);
        let (mut room_id, mut room_users) = ([0u8; 8], [0u8; 8]);
        let (mut skin_value, mut audio_array) = ([0u8; 8], [0u8; 8]);
        let mut config_headers = [[0u8; DICTIONARY_HEADER_LEN]; 3];
        let room_offsets = &o.osu_game_online_multiplayer_multiplayer_room;
        let ranked_room = client != 0 && room != 0;
        let working = (beatmap.is_some() && working != 0).then_some(working);
        {
            let mut stage = Stage::<20>::new();
            stage.push(
                add(
                    info,
                    o.osu_game_rulesets_ruleset_info.online_id_k_backing_field,
                )
                .ok()?,
                &mut gamemode,
            );
            stage.push(add(list, 8).ok()?, &mut header);
            if let Some(working) = working {
                stage.push(add(working, working_offsets.beatmap_info).ok()?, &mut pair);
            }
            if connected != 0 {
                stage.push(add(connected, 0x40).ok()?, &mut connected_value);
            }
            if ranked_room {
                stage.push(
                    add(room, room_offsets.match_state_k_backing_field).ok()?,
                    &mut ranked_state,
                );
                stage.push(add(room, room_offsets.room_id).ok()?, &mut room_id);
                if let Some(users) = room_offsets.users_k_backing_field {
                    stage.push(add(room, users).ok()?, &mut room_users);
                }
            }
            if chat_state != 0 {
                stage.push(add(chat_state, 0x40).ok()?, &mut chat_status);
            }
            if let Some(addr) = link(
                wrapped,
                o.osu_framework_platform_storage.base_path_k_backing_field,
            ) {
                stage.push(addr, &mut base_path);
            }
            if beatmap_decoupled != 0 {
                stage.push(add(beatmap_decoupled, 0x20).ok()?, &mut beatmap_time);
                stage.push(
                    add(
                        beatmap_decoupled,
                        o.osu_framework_timing_decoupling_framed_clock
                            .source_k_backing_field,
                    )
                    .ok()?,
                    &mut track,
                );
                if running_offset != 0 {
                    stage.push(
                        add(beatmap_decoupled, running_offset).ok()?,
                        &mut beatmap_running,
                    );
                }
            }
            if user_state != 0 {
                stage.push(
                    add(
                        user_state,
                        o.osu_game_online_api_local_user_state.local_user,
                    )
                    .ok()?,
                    &mut user_bindable,
                );
            }
            if let Some(addr) = skin_value_addr {
                stage.push(addr, &mut skin_value);
            }
            if stores_present {
                for (hdr, store) in config_headers
                    .iter_mut()
                    .zip([local_store, framework_store, cache_dict])
                {
                    stage.push(add(store, DICTIONARY_HEADER).ok()?, hdr);
                }
            }
            if let Some(addr) = audio_array_addr {
                stage.push(addr, &mut audio_array);
            }
            stage.read(&self.process)?;
        }
        let marker = le_i32(&header[8..]);
        let value = u64::from_le_bytes(header[..8].try_into().unwrap());
        let (size, items) = list_shape(list, marker, value).ok()?;
        let beatmap_pair = match working {
            Some(_) => Some((le_pointer(&pair[..8])?, le_pointer(&pair[8..])?)),
            None => None,
        };
        let [base_path, track, user_bindable, skin_value, audio_array] =
            pointers([base_path, track, user_bindable, skin_value, audio_array])?;
        let ranked_state = if ranked_room {
            le_pointer(&ranked_state)?
        } else {
            0
        };
        let room_users = if ranked_room && room_offsets.users_k_backing_field.is_some() {
            le_pointer(&room_users)?
        } else {
            0
        };
        let skin_info_offset = o.osu_game_skinning_skin.skin_info;
        let skin_live_addr = (skin_value != 0 && skin_info_offset != 0)
            .then(|| skin_value.checked_add(skin_info_offset))
            .flatten();
        let skin_name_addr = link(skin_value, o.osu_game_skinning_skin.name_k_backing_field);

        // Level 3: screen slots, beatmap head/fields, ranked state, room users header, base path,
        // track length/adjustments, local user, and skin info/name.
        let b = &o.osu_game_beatmaps_beatmap_info;
        let len = size.checked_mul(8).filter(|len| *len <= BATCHED_LIST_BYTES)?;
        let (mut status, mut hash) = ([0u8; 4], [0u8; 8]);
        let (mut map_id, mut object_count, mut set_id) = ([0u8; 4], [0u8; 4], [0u8; 4]);
        let (mut metadata, mut difficulty, mut file_hash, mut difficulty_name, mut files) =
            ([0u8; 8], [0u8; 8], [0u8; 8], [0u8; 8], [0u8; 8]);
        let (mut track_length, mut track_adjustments) = ([0u8; 8], [0u8; 8]);
        let (mut user, mut skin_live, mut skin_name) = ([0u8; 8], [0u8; 8], [0u8; 8]);
        let mut users_header = [0u8; 12];
        let mut base_path_head = [0u8; STRING_HEAD];
        let mut ranked_fields = RankedState::default();
        let base_path_span = if base_path != 0 {
            Some(self.string_head_span(base_path)?)
        } else {
            None
        };
        let read_beatmap_full = matches!(beatmap_pair, Some((info, set)) if info != 0 && set != 0);
        let mut screen = 0;
        let mut slots_small = [0u8; 64];
        let mut slots_large = if len > 64 {
            vec![0u8; len]
        } else {
            Vec::new()
        };
        let slots: &mut [u8] = if len <= 64 {
            &mut slots_small[..len]
        } else {
            &mut slots_large
        };
        {
            let mut stage = Stage::<28>::new();
            if len > 0 {
                stage.push(items, slots);
            }
            if let Some((info, set)) = beatmap_pair.filter(|(info, _)| *info != 0) {
                stage.push(add(info, b.status_int_k_backing_field).ok()?, &mut status);
                stage.push(add(info, b.md5_hash_k_backing_field).ok()?, &mut hash);
                if set != 0 {
                    stage.push(add(info, b.metadata_k_backing_field).ok()?, &mut metadata);
                    stage.push(
                        add(info, b.difficulty_k_backing_field).ok()?,
                        &mut difficulty,
                    );
                    stage.push(add(info, b.hash_k_backing_field).ok()?, &mut file_hash);
                    stage.push(
                        add(info, b.difficulty_name_k_backing_field).ok()?,
                        &mut difficulty_name,
                    );
                    stage.push(add(info, b.online_id_k_backing_field).ok()?, &mut map_id);
                    stage.push(
                        add(info, b.total_object_count_k_backing_field).ok()?,
                        &mut object_count,
                    );
                    stage.push(
                        add(
                            set,
                            o.osu_game_beatmaps_beatmap_set_info.online_id_k_backing_field,
                        )
                        .ok()?,
                        &mut set_id,
                    );
                    stage.push(add(set, 0x20).ok()?, &mut files);
                }
            }
            if ranked_state != 0 {
                ranked_fields.push(o, ranked_state, &mut stage)?;
            }
            if room_users != 0 {
                stage.push(add(room_users, 8).ok()?, &mut users_header);
            }
            if track != 0 {
                stage.push(
                    add(track, o.osu_framework_audio_track_track.length).ok()?,
                    &mut track_length,
                );
                if let Some(offset) = adjustments_offset {
                    stage.push(add(track, offset).ok()?, &mut track_adjustments);
                }
            }
            if let Some(addr) = skin_live_addr {
                stage.push(addr, &mut skin_live);
            }
            if let Some(addr) = skin_name_addr {
                stage.push(addr, &mut skin_name);
            }
            if user_bindable != 0 {
                stage.push(add(user_bindable, 0x20).ok()?, &mut user);
            }
            if let Some((addr, head_len)) = base_path_span {
                stage.push(addr, &mut base_path_head[..head_len]);
            }
            stage.read(&self.process)?;
        }
        for slot in slots.chunks_exact(8) {
            screen = le_pointer(slot)?;
        }
        let head = match beatmap_pair {
            None => None,
            Some((0, _)) => Some(BeatmapHead {
                info: 0,
                set: 0,
                status: 0,
                hash: 0,
                full: None,
            }),
            Some((info, set)) => Some(BeatmapHead {
                info,
                set,
                status: le_i32(&status),
                hash: le_pointer(&hash)?,
                full: if read_beatmap_full {
                    Some(BeatmapHeadFields {
                        metadata: le_pointer(&metadata)?,
                        difficulty: le_pointer(&difficulty)?,
                        file_hash: le_pointer(&file_hash)?,
                        difficulty_name: le_pointer(&difficulty_name)?,
                        map_id,
                        object_count,
                        set_id,
                        files: le_pointer(&files)?,
                    })
                } else {
                    None
                },
            }),
        };
        let base_path_decoded = if wrapped == 0 {
            None
        } else if base_path == 0 {
            Some(String::new())
        } else {
            let (_, head_len) = base_path_span?;
            self.string_from_head(base_path, &base_path_head[..head_len])
        };
        let user_ptr = if user_bindable == 0 {
            0
        } else {
            le_pointer(&user)?
        };
        let skin = if skin_manager == 0
            || (skin_current_addr.is_some()
                && (skin_current == 0
                    || (skin_value_addr.is_some()
                        && (skin_value == 0 || skin_name_addr.is_some()))))
        {
            Some(CapturedSkin {
                manager: skin_manager,
                current: skin_current,
                skin: skin_value,
                live: match skin_live_addr {
                    Some(_) => Some(le_pointer(&skin_live)?),
                    None => None,
                },
                name_object: if skin_name_addr.is_some() {
                    le_pointer(&skin_name)?
                } else {
                    0
                },
            })
        } else {
            None
        };
        let root_prefetch = RootPrefetch {
            client,
            connected: connected != 0 && connected_value[0] == 1,
            room,
            chat_status: (chat_state != 0).then(|| le_i32(&chat_status) as i64),
            base_path: base_path_decoded,
            beatmap_clock,
            beatmap_decoupled,
            beatmap_time: le_f64(&beatmap_time),
            beatmap_running: beatmap_running[0],
            track,
            track_length: (track != 0).then(|| le_f64(&track_length)),
            track_adjustments: if track != 0 && adjustments_offset.is_some() {
                le_pointer(&track_adjustments)?
            } else {
                0
            },
            has_clock: beatmap_decoupled != 0
                && running_offset != 0
                && adjustments_offset.is_some(),
            user_state_present: user_state != 0,
            user: user_ptr,
            skin,
            room_head: ranked_room.then_some(RoomHead {
                room,
                room_id,
                users: room_offsets
                    .users_k_backing_field
                    .map(|_| room_users.to_le_bytes()),
                users_header: (room_users != 0).then_some(users_header),
                ranked: (ranked_state != 0).then_some((ranked_state, ranked_fields)),
            }),
            ranked_state,
            ranked_room,
            config_headers: stores_present.then_some(CapturedConfigHeaders {
                local: config_headers[0],
                framework: config_headers[1],
                cache: config_headers[2],
            }),
            audio_array: audio_array_addr.map(|_| audio_array),
        };
        Some((le_i32(&gamemode) as i64, screen, head, root_prefetch))
    }

    /// `beatmap_hash` is the current beatmap's MD5 string object, when the batched gamemode
    /// and screen read carried its head for `menu`; its value rides along for `menu`'s
    /// checksum comparison.
    pub(super) fn prefetch_menu_global(&mut self, beatmap_hash: Option<usize>) {
        let prefetched = self.menu_global_batched(beatmap_hash).unwrap_or_default();
        self.menu_global = prefetched.global;
        if prefetched.track_length.is_some() {
            self.captured_track_length = prefetched.track_length;
        }
        if let (Some(hash), Some((_, _, carried))) =
            (prefetched.beatmap_hash, &mut self.captured_beatmap)
        {
            *carried = Some(hash);
        }
        self.captured_clock = prefetched.clock;
        self.captured_skin = prefetched.skin;
        self.captured_room = prefetched.room;
    }

    fn menu_global_batched(&self, beatmap_hash: Option<usize>) -> Option<MenuPrefetch> {
        if self.process.pointer_size() != 8 {
            return None;
        }
        let client = self.root(GameRoot::MultiplayerClient).ok()?;
        let chat = self.root(GameRoot::ChatOverlay).ok()?;
        let storage = self.root(GameRoot::Storage).ok()?;
        let beatmap_clock = self.root(GameRoot::BeatmapClock).ok()?;
        let api = self.api().ok()?;
        let skin_manager = self.root(GameRoot::SkinManager).unwrap_or(0);
        let decoupled_offset = self
            .offsets
            .osu_game_beatmaps_framed_beatmap_clock
            .decoupled_track;
        let running_offset = self
            .offsets
            .osu_framework_timing_decoupling_framed_clock
            .running;
        let adjustments_offset = self.offsets.audio_component.as_ref().map(|c| c.adjustments);
        let skin_current_addr = (skin_manager != 0)
            .then(|| {
                skin_manager
                    .checked_add(self.offsets.osu_game_skinning_skin_manager.current_skin)
            })
            .flatten();

        // Level one: fields of the game roots.
        let mut level = [[0u8; 8]; 6];
        let [
            connected,
            room,
            state,
            wrapped,
            beatmap_decoupled,
            user_state,
        ] = &mut level;
        let mut skin_current = [0u8; 8];
        let mut hash_head = [0u8; STRING_HEAD];
        let mut stage = Stage::<8>::new();
        let hash_len = match beatmap_hash {
            Some(hash) if hash != 0 => {
                let (address, len) = self.string_head_span(hash)?;
                stage.push(address, &mut hash_head[..len]);
                len
            }
            _ => 0,
        };
        if let Some(addr) = skin_current_addr {
            stage.push(addr, &mut skin_current);
        }
        if client != 0 {
            stage.push(
                add(
                    client,
                    self.offsets
                        .osu_game_online_multiplayer_online_multiplayer_client
                        .is_connected_k_backing_field,
                )
                .ok()?,
                connected,
            );
            stage.push(
                add(
                    client,
                    self.offsets
                        .osu_game_online_multiplayer_multiplayer_client
                        .room,
                )
                .ok()?,
                room,
            );
        }
        stage.push(
            add(chat, self.offsets.osu_game_overlays_chat_overlay.state).ok()?,
            state,
        );
        stage.push(
            add(
                storage,
                self.offsets
                    .osu_game_io_wrapped_storage
                    .underlying_storage_k_backing_field,
            )
            .ok()?,
            wrapped,
        );
        stage.push(
            add(beatmap_clock, decoupled_offset).ok()?,
            beatmap_decoupled,
        );
        if api != 0 {
            stage.push(
                add(
                    api,
                    self.offsets.osu_game_online_api_apiaccess.local_user_state,
                )
                .ok()?,
                user_state,
            );
        }
        stage.read(&self.process)?;
        let [
            connected,
            room,
            state,
            wrapped,
            beatmap_decoupled,
            user_state,
        ] = pointers(level)?;

        let skin_current = le_pointer(&skin_current)?;
        let skin_value_addr = (skin_current != 0)
            .then(|| skin_current.checked_add(0x20))
            .flatten();

        // Level two: values behind them.
        let (mut connected_value, mut chat_status, mut base_path) = ([0u8; 1], [0u8; 4], [0u8; 8]);
        let (mut time, mut track, mut user_bindable, mut ranked_state) =
            ([0u8; 8], [0u8; 8], [0u8; 8], [0u8; 8]);
        let (mut room_id, mut room_users) = ([0u8; 8], [0u8; 8]);
        let (mut beatmap_running, mut skin_value) = ([0u8; 1], [0u8; 8]);
        let room_offsets = &self.offsets.osu_game_online_multiplayer_multiplayer_room;
        let mut stage = Stage::<11>::new();
        if let Some(addr) = skin_value_addr {
            stage.push(addr, &mut skin_value);
        }
        if connected != 0 {
            stage.push(add(connected, 0x40).ok()?, &mut connected_value);
        }
        stage.push(add(state, 0x40).ok()?, &mut chat_status);
        stage.push(
            add(
                wrapped,
                self.offsets
                    .osu_framework_platform_storage
                    .base_path_k_backing_field,
            )
            .ok()?,
            &mut base_path,
        );
        // DecouplingFramedClock.<CurrentTime>k__BackingField, as in `clock_current_time`, and
        // the beatmap track `mp3_length` reads through the same chain.
        if beatmap_decoupled != 0 {
            stage.push(add(beatmap_decoupled, 0x20).ok()?, &mut time);
            stage.push(
                add(
                    beatmap_decoupled,
                    self.offsets
                        .osu_framework_timing_decoupling_framed_clock
                        .source_k_backing_field,
                )
                .ok()?,
                &mut track,
            );
            if running_offset != 0 {
                stage.push(
                    add(beatmap_decoupled, running_offset).ok()?,
                    &mut beatmap_running,
                );
            }
        }
        if user_state != 0 {
            stage.push(
                add(
                    user_state,
                    self.offsets.osu_game_online_api_local_user_state.local_user,
                )
                .ok()?,
                &mut user_bindable,
            );
        }
        let ranked_room = client != 0 && room != 0;
        if ranked_room {
            stage.push(
                add(room, room_offsets.match_state_k_backing_field).ok()?,
                &mut ranked_state,
            );
            // `room`'s first reads.
            stage.push(add(room, room_offsets.room_id).ok()?, &mut room_id);
            if let Some(users) = room_offsets.users_k_backing_field {
                stage.push(add(room, users).ok()?, &mut room_users);
            }
        }
        stage.read(&self.process)?;
        let base_path = le_pointer(&base_path)?;
        let track = le_pointer(&track)?;
        let user_bindable = le_pointer(&user_bindable)?;
        let skin_value = le_pointer(&skin_value)?;
        let skin_info_offset = self.offsets.osu_game_skinning_skin.skin_info;
        let skin_live_addr = (skin_value != 0 && skin_info_offset != 0)
            .then(|| skin_value.checked_add(skin_info_offset))
            .flatten();
        let skin_name_addr = (skin_value != 0)
            .then(|| {
                skin_value.checked_add(self.offsets.osu_game_skinning_skin.name_k_backing_field)
            })
            .flatten();
        let ranked_state = if ranked_room {
            le_pointer(&ranked_state)?
        } else {
            0
        };

        // Level three: the base-path string, the track length, the local user,
        // `ranked_play`'s first reads, and `room`'s users list header.
        let (mut track_length, mut user) = ([0u8; 8], [0u8; 8]);
        let (mut track_adjustments, mut skin_live, mut skin_name) = ([0u8; 8], [0u8; 8], [0u8; 8]);
        let mut head = [0u8; STRING_HEAD];
        let mut ranked_fields = RankedState::default();
        let room_users = if ranked_room && room_offsets.users_k_backing_field.is_some() {
            le_pointer(&room_users)?
        } else {
            0
        };
        let mut users_header = [0u8; 12];
        let mut stage = Stage::<14>::new();
        if ranked_state != 0 {
            ranked_fields.push(&self.offsets, ranked_state, &mut stage)?;
        }
        if room_users != 0 {
            stage.push(add(room_users, 8).ok()?, &mut users_header);
        }
        if track != 0 {
            stage.push(
                add(track, self.offsets.osu_framework_audio_track_track.length).ok()?,
                &mut track_length,
            );
            if let Some(offset) = adjustments_offset {
                stage.push(add(track, offset).ok()?, &mut track_adjustments);
            }
        }
        if let Some(addr) = skin_live_addr {
            stage.push(addr, &mut skin_live);
        }
        if let Some(addr) = skin_name_addr {
            stage.push(addr, &mut skin_name);
        }
        if user_bindable != 0 {
            stage.push(add(user_bindable, 0x20).ok()?, &mut user);
        }
        let head_len = if base_path == 0 {
            0
        } else {
            let (address, len) = self.string_head_span(base_path)?;
            stage.push(address, &mut head[..len]);
            len
        };
        stage.read(&self.process)?;
        let base_path = if base_path == 0 {
            String::new()
        } else {
            self.string_from_head(base_path, &head[..head_len])?
        };
        let user = if user_bindable == 0 {
            0
        } else {
            le_pointer(&user)?
        };
        // Chains later readers share, as the player path carries them.
        self.capture_multiplayer_room
            .store(if client == 0 { 0 } else { room }, Ordering::Relaxed);
        if beatmap_decoupled != 0 {
            self.capture_track.store(track, Ordering::Relaxed);
        }
        if ranked_room {
            self.capture_ranked_state
                .store(ranked_state, Ordering::Relaxed);
        }
        if user_state != 0 {
            self.capture_user.store(user, Ordering::Relaxed);
        }
        Some(MenuPrefetch {
            global: MenuGlobal {
                multi: (client != 0).then_some((connected != 0 && connected_value[0] == 1, room)),
                chat_status: Some(le_i32(&chat_status) as i64),
                base_path: Some(base_path),
                beatmap_time: (beatmap_decoupled != 0).then(|| (beatmap_clock, le_f64(&time))),
            },
            track_length: (track != 0).then(|| le_f64(&track_length)),
            clock: if beatmap_decoupled != 0
                && running_offset != 0
                && adjustments_offset.is_some()
            {
                Some(CapturedClock {
                    player: 0,
                    decoupled: beatmap_decoupled,
                    running: beatmap_running[0],
                    track,
                    audio: if track != 0 {
                        le_pointer(&track_adjustments)?
                    } else {
                        0
                    },
                })
            } else {
                None
            },
            skin: if skin_manager == 0
                || (skin_current_addr.is_some()
                    && (skin_current == 0
                        || (skin_value_addr.is_some()
                            && (skin_value == 0 || skin_name_addr.is_some()))))
            {
                Some(CapturedSkin {
                    manager: skin_manager,
                    current: skin_current,
                    skin: skin_value,
                    live: match skin_live_addr {
                        Some(_) => Some(le_pointer(&skin_live)?),
                        None => None,
                    },
                    name_object: if skin_name_addr.is_some() {
                        le_pointer(&skin_name)?
                    } else {
                        0
                    },
                })
            } else {
                None
            },
            // An undecodable string is left to `menu`'s own read.
            beatmap_hash: match beatmap_hash {
                Some(0) => Some(String::new()),
                Some(hash) => self.string_from_head(hash, &hash_head[..hash_len]),
                None => None,
            },
            room: ranked_room.then_some(RoomHead {
                room,
                room_id,
                users: room_offsets
                    .users_k_backing_field
                    .map(|_| room_users.to_le_bytes()),
                users_header: (room_users != 0).then_some(users_header),
                ranked: (ranked_state != 0).then_some((ranked_state, ranked_fields)),
            }),
        })
    }
}

/// What [`LazerMemory::menu_global_batched`] reads for `global` and for later readers.
#[derive(Default)]
struct MenuPrefetch {
    global: MenuGlobal,
    track_length: Option<f64>,
    clock: Option<CapturedClock>,
    skin: Option<CapturedSkin>,
    beatmap_hash: Option<String>,
    room: Option<RoomHead>,
}
