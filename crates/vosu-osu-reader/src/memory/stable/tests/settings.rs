use super::*;

#[test]
fn settings_rescan_empty_dictionary_batch_values_recover_errors_and_read_mania_fallback() {
    let mut bytes = vec![0; 0x2000];
    put_u32(&mut bytes, 0x700, 0x100);
    put_u32(&mut bytes, 0x100, 0x300);
    put_u32(&mut bytes, 0x800, 0x104);
    put_u32(&mut bytes, 0x104, 0x500);
    put_u32(&mut bytes, 0x308, 0x900);
    put_u32(&mut bytes, 0x508, 0xd00);
    let pattern = Pattern::parse(MANIA_PATTERN, false).unwrap();
    for (index, (&byte, &mask)) in pattern.bytes().iter().zip(pattern.mask()).enumerate() {
        bytes[0x1200 + index] = if mask == 0 { 1 } else { byte }
    }
    put_u32(&mut bytes, 0x1201, 0x1300);
    put_i32(&mut bytes, 0x1300, 17);
    let memory = Arc::new(MutableMemory {
        bytes: ArcSwap::from_pointee(bytes),
        batches: AtomicUsize::new(0),
    });
    let process = crate::process::test_scans::scanning_handle(memory.clone(), ProcessBitness::X86);
    let mut reader = StableMemory::new(process, fixture_patterns());
    reader.gameplay_mode = 3;
    // The scroll-speed scan runs beside the captures, so a later one picks its result up.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let first = loop {
        let ReadStatus::Ready(settings) = reader.settings().unwrap() else {
            panic!()
        };
        if settings.contains_key("mania.scrollSpeed") {
            break settings;
        }
        assert!(std::time::Instant::now() < deadline, "scan result unused");
        std::thread::yield_now();
    };
    assert_eq!(first.get("mania.scrollSpeed"), Some(&json!(17.0)));
    assert!(!first.contains_key("audio.volume.master"));
    {
        let mut bytes = (**memory.bytes.load()).clone();
        put_i32(&mut bytes, 0x31c, 3);
        put_u32(&mut bytes, 0x908, 0xa00);
        put_u32(&mut bytes, 0x90c, 0xb00);
        put_string(&mut bytes, 0xa00, "VolumeUniversal");
        bytes[0xb04..0xb0c].copy_from_slice(&42.0f64.to_le_bytes());
        put_u32(&mut bytes, 0x918, 0xc00);
        put_u32(&mut bytes, 0x91c, 0xffff);
        put_string(&mut bytes, 0xc00, "VolumeMusic");
        put_u32(&mut bytes, 0x928, 0xe00);
        put_u32(&mut bytes, 0x92c, 0xf00);
        put_string(&mut bytes, 0xe00, "ManiaSpeed");
        bytes[0xf04..0xf0c].copy_from_slice(&9.0f64.to_le_bytes());
        memory.bytes.store(Arc::new(bytes));
    }
    let before_batches = memory.batches.load(Ordering::Relaxed);
    let ReadStatus::Ready(second) = reader.settings().unwrap() else {
        panic!()
    };
    assert_eq!(second.get("audio.volume.master"), Some(&json!(42.0)));
    assert!(!second.contains_key("audio.volume.music"));
    assert_eq!(second.get("mania.scrollSpeed"), Some(&json!(17.0)));
    assert!(memory.batches.load(Ordering::Relaxed) >= before_batches + 2);
    {
        let mut bytes = (**memory.bytes.load()).clone();
        put_u32(&mut bytes, 0x1201, 0xffff);
        memory.bytes.store(Arc::new(bytes));
    }
    let ReadStatus::Ready(fallback) = reader.settings().unwrap() else {
        panic!()
    };
    assert_eq!(fallback.get("mania.scrollSpeed"), Some(&json!(9.0)));
    assert_eq!(fallback.get("audio.volume.master"), Some(&json!(42.0)));
}

#[test]
fn current_map_mania_speed_reports_availability_without_stale_values() {
    let mut bytes = vec![0; 0x400];
    put_u32(&mut bytes, 0x101, 0x200);
    put_i32(&mut bytes, 0x200, 18);
    let mut reader = StableMemory::new(handle(0, bytes), fixture_patterns());
    reader.mania_speed_address = 0x100;
    let mut settings: Settings = [
        ("mania.scrollSpeed".into(), json!(9.0)),
        ("mania.usePerBeatmapSpeedScale".into(), json!(true)),
    ]
    .into();
    reader.apply_mania_speed(&mut settings);
    assert_eq!(settings["mania.perBeatmapScrollSpeed"], 18.0);
    settings.insert("mania.usePerBeatmapSpeedScale".into(), json!(false));
    reader.apply_mania_speed(&mut settings);
    assert_eq!(settings["mania.perBeatmapScrollSpeed"], Value::Null);
    reader.read_mania_scroll_speed = false;
    reader.apply_mania_speed(&mut settings);
    assert_eq!(settings["mania.perBeatmapScrollSpeed"], Value::Null);
}
