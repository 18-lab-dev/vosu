use super::*;

fn patch_zip_unix_modes(path: &Path, modes: &[(&str, u32)]) {
    let mut bytes = std::fs::read(path).unwrap();
    let eocd = bytes
        .windows(4)
        .rposition(|window| window == b"PK\x05\x06")
        .expect("EOCD signature");
    let cd_offset = u32::from_le_bytes(bytes[eocd + 16..eocd + 20].try_into().unwrap()) as usize;
    let cd_size = u32::from_le_bytes(bytes[eocd + 12..eocd + 16].try_into().unwrap()) as usize;
    let cd_end = cd_offset + cd_size;
    let mut cursor = cd_offset;
    let mut patched = 0usize;
    while cursor < cd_end {
        assert_eq!(&bytes[cursor..cursor + 4], b"PK\x01\x02");
        let name_len = u16::from_le_bytes([bytes[cursor + 28], bytes[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([bytes[cursor + 30], bytes[cursor + 31]]) as usize;
        let comment_len = u16::from_le_bytes([bytes[cursor + 32], bytes[cursor + 33]]) as usize;
        let name = std::str::from_utf8(&bytes[cursor + 46..cursor + 46 + name_len]).unwrap();
        if let Some((_, mode)) = modes.iter().find(|(entry_name, _)| *entry_name == name) {
            // Mark version-made-by host OS as Unix (3) and store full 16-bit
            // POSIX mode in external_file_attributes high 16 bits.
            bytes[cursor + 5] = 3;
            bytes[cursor + 38..cursor + 42].copy_from_slice(&(mode << 16).to_le_bytes());
            patched += 1;
        }
        cursor += 46 + name_len + extra_len + comment_len;
    }
    assert_eq!(patched, modes.len());
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn zip_preserves_safe_execute_bit_and_strips_special_and_write_bits() {
    use std::os::unix::fs::PermissionsExt as _;

    let modes = [
        ("bin/exec", 0o100755),
        ("bin/setuid", 0o104755),
        ("bin/setgid_world_write", 0o102777),
        ("bin/sticky_exec", 0o101755),
        ("data/plain.txt", 0o100644),
    ];
    let zip = make_zip(&[
        ("bin/exec", b"#!/bin/sh\n", None),
        ("bin/setuid", b"#!/bin/sh\n", None),
        ("bin/setgid_world_write", b"#!/bin/sh\n", None),
        ("bin/sticky_exec", b"#!/bin/sh\n", None),
        ("data/plain.txt", b"hello", None),
    ]);
    patch_zip_unix_modes(zip.path(), &modes);

    // Confirm the archive carries the raw POSIX modes (including setuid,
    // setgid, sticky, and world-write) before extraction.
    {
        let mut archive = zip::ZipArchive::new(zip.reopen().unwrap()).unwrap();
        for (name, expected_mode) in modes {
            assert_eq!(
                archive.by_name(name).unwrap().unix_mode(),
                Some(expected_mode),
                "archive mode mismatch for {name}"
            );
        }
    }

    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("extracted");
    extract_zip_atomic(
        zip.path(),
        &target,
        ZipLimits::default(),
        &CancellationToken::new(),
    )
    .unwrap();

    for exec_rel in [
        "bin/exec",
        "bin/setuid",
        "bin/setgid_world_write",
        "bin/sticky_exec",
    ] {
        let mode = std::fs::metadata(target.join(exec_rel))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o7777,
            0o755,
            "expected safe 0o755 for {exec_rel}, got {:#o}",
            mode & 0o7777
        );
    }

    let plain_mode = std::fs::metadata(target.join("data/plain.txt"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(
        plain_mode & 0o111,
        0,
        "expected non-executable plain file, got {:#o}",
        plain_mode & 0o7777
    );
}

#[test]
fn zip_strips_group_and_world_write_bits_on_dirs_and_files() {
    use std::os::unix::fs::PermissionsExt as _;

    let zip = tempfile::NamedTempFile::new().unwrap();
    {
        let mut writer = zip::ZipWriter::new(zip.reopen().unwrap());
        let options = zip::write::SimpleFileOptions::default();
        writer.add_directory("runtime/", options).unwrap();
        writer.start_file("runtime/vosulay", options).unwrap();
        writer.write_all(b"#!/bin/sh\n").unwrap();
        writer.start_file("runtime/libcef.so", options).unwrap();
        writer.write_all(b"elf").unwrap();
        writer
            .start_file("runtime/nested/data.json", options)
            .unwrap();
        writer.write_all(b"{}").unwrap();
        writer.finish().unwrap();
    }
    patch_zip_unix_modes(
        zip.path(),
        &[
            ("runtime/", 0o040777),
            ("runtime/vosulay", 0o100777),
            ("runtime/libcef.so", 0o100666),
            ("runtime/nested/data.json", 0o100664),
        ],
    );

    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("pkg");
    extract_zip_atomic(
        zip.path(),
        &target,
        ZipLimits::default(),
        &CancellationToken::new(),
    )
    .unwrap();

    for (rel, want) in [
        ("runtime", 0o755),
        ("runtime/nested", 0o755),
        ("runtime/vosulay", 0o755),
        ("runtime/libcef.so", 0o644),
        ("runtime/nested/data.json", 0o644),
    ] {
        let mode = std::fs::metadata(target.join(rel))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777;
        assert_eq!(mode & 0o022, 0, "{rel} retained write bits: {mode:#o}");
        assert_eq!(mode, want, "{rel} mode mismatch: {mode:#o}");
    }
    let root_mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o7777;
    assert_eq!(
        root_mode & 0o022,
        0,
        "root dir retained write bits: {root_mode:#o}"
    );
}
