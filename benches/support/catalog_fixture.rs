use semver::Version;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use vosu_core::catalog::{resolver::*, sources::SourceIdentity};
use vosu_net::streaming::{NetworkError, ZipLimits, extract_zip_atomic, preflight_zip_entries};
use vosu_plugin_api::{
    catalog::Catalog,
    manifest::{PackageKind, PackageManifest},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

pub const CANDIDATES: usize = 128;
const CHAIN: usize = 24;
const TARGET: &str = "x86_64-unknown-linux-gnu";
pub const MEMBERS: usize = 256;
const FILE_SIZE: usize = 16 * 1024;
pub const LIMITS: ZipLimits = ZipLimits {
    max_entries: MEMBERS,
    max_expanded_bytes: (MEMBERS * FILE_SIZE) as u64,
};

fn namespace(i: usize) -> String {
    format!("bench.fixture.provider{i:03}")
}

fn cap(i: usize, range: &str) -> Value {
    json!({"id": format!("field:{}", namespace(i)), "version": range})
}

pub fn catalog() -> (Vec<Catalog>, Vec<SourceIdentity>) {
    let package =
        json!({"url":"https://example.invalid/fixture.zip", "sha256":"b".repeat(64), "size":8192});
    let mut sources = vec![SourceIdentity::parse("bench/main").unwrap().identity];
    // Interleave two incompatible versions with each intended provider. The
    // unused providers exercise the same eligibility/ranking and scan path.
    let entries: Vec<_> = (0..CANDIDATES - 1).map(|index| {
        let (id, major) = if index < CHAIN * 3 {
            (index / 3, [2, 1, 3][index % 3])
        } else {
            (index - CHAIN * 2, 1)
        };
        let name = namespace(id);
        let ver = format!("{major}.0.0");
        let requires: Vec<_> = (id > 0 && id < CHAIN).then(|| cap(id - 1, "^1")).into_iter().collect();
        sources.push(SourceIdentity::parse(format!("bench/catalog{index:03}")).unwrap().identity);
        json!({"id":name, "name":name, "version":ver, "host":"^2.0.0", "runtime":"process",
            "provides":[{"id":format!("field:{name}"),"version":ver,"schema_version":ver,"lanes":[]}],
            "requires":requires, "packages":{TARGET:package}})
    }).collect();
    let root = Catalog::parse(
        &json!({"catalog_version":2,"name":"Synthetic benchmark catalog",
        "published":"2026-11-24T00:00:00Z", "tools":[{
            "id":"benchmark-tool", "name":"Benchmark tool", "version":"1.0.0", "host":"^2.0.0",
            "requires":[cap(CHAIN - 1, "^1"),cap(7, "^1")],
            "optional":[cap(5, "^1"),cap(CHAIN + 4, "^1")],"packages":{"any":package}
        }]})
        .to_string(),
    )
    .unwrap();
    let catalogs = std::iter::once(root)
        .chain(entries.into_iter().map(|entry| {
            Catalog::parse(
                &json!({"catalog_version":2,"name":"Synthetic benchmark catalog",
            "published":"2026-11-24T00:00:00Z", "plugins":[entry]})
                .to_string(),
            )
            .unwrap()
        }))
        .collect();
    (catalogs, sources)
}

pub fn candidates<'a>(
    catalogs: &'a [Catalog],
    sources: &'a [SourceIdentity],
) -> Vec<Candidate<'a>> {
    std::iter::once((PackageKind::Tool, &catalogs[0].tools[0]))
        .chain(
            catalogs[1..]
                .iter()
                .map(|catalog| (PackageKind::Plugin, &catalog.plugins[0])),
        )
        .zip(sources)
        .enumerate()
        .map(|(order, ((kind, entry), source))| Candidate {
            kind,
            entry,
            source,
            source_order: order,
            catalog_order: 0,
            trusted: false,
        })
        .collect()
}

pub fn solve(candidates: &[Candidate<'_>]) -> Resolution {
    let root = candidates[0];
    resolve(
        &Snapshot {
            candidates,
            installed: &[],
            builtins: &BuiltinProviders::default(),
            application: &Version::new(2, 1, 0),
            target: TARGET,
            max_package_bytes: 16_384,
        },
        &[Request {
            kind: root.kind,
            id: &root.entry.id,
            source: root.source,
        }],
    )
}

pub fn correct_plan(result: &Resolution) -> bool {
    let chosen = |i| 3 * i + 2;
    let has_edge = |consumer, provider: usize, optional| {
        result.edges.iter().any(|edge| {
            edge.consumer == Node::Catalog(consumer)
                && edge.provider == Some(Node::Catalog(chosen(provider)))
                && edge.requirement.id == format!("field:{}", namespace(provider))
                && edge.requirement.raw_version == "^1"
                && edge.optional == optional
        })
    };
    result.errors.is_empty()
        && result
            .adds
            .iter()
            .copied()
            .eq((0..CHAIN).map(chosen).chain([0]))
        && result.edges.len() == CHAIN + 2
        && (1..CHAIN).all(|i| has_edge(chosen(i), i - 1, false))
        && has_edge(0, CHAIN - 1, false)
        && has_edge(0, 7, false)
        && has_edge(0, 5, true)
}

pub fn manifest(i: usize) -> String {
    // First-party synthetic SDK documents, not scraped or copied packages.
    format!(
        "kind='tool'\nmanifest_version=1\nid='fixture-{i:03}'\nname='Synthetic tool {i:03}'\nversion='1.2.3'\nhost='^2.0.0'\n[[requires]]\nid='field:{}'\nversion='^1'\n[[optional]]\nid='action:bench.fixture.refresh'\nversion='^2'\n[ui]\nroot='www'\nentry='app.html'\n",
        namespace(i)
    )
}

pub fn correct_manifest(i: usize, manifest: &PackageManifest) -> bool {
    let fields = manifest.fields();
    matches!(manifest, PackageManifest::Tool(tool) if tool.ui.root == "www" && tool.ui.entry == "app.html")
        && fields.id == format!("fixture-{i:03}")
        && fields.version == "1.2.3"
        && fields.host == "^2.0.0"
        && matches!(fields.requires, [cap] if cap.id == format!("field:{}", namespace(i)) && cap.version == "^1")
        && matches!(fields.optional, [cap] if cap.id == "action:bench.fixture.refresh" && cap.version == "^2")
}

fn member(i: usize) -> String {
    format!("asset-{i:03}.dat")
}

fn file_mode(i: usize) -> u32 {
    if i.is_multiple_of(16) { 0o755 } else { 0o644 }
}

pub fn zip_fixture(path: &Path) -> Vec<[u8; 32]> {
    let mut zip = ZipWriter::new(fs::File::create(path).unwrap());
    zip.set_comment("Synthetic tool package: 256 deterministic fixture assets, uncompressed for repeatable I/O.").unwrap();
    let mut seed = 0x9dc2_46a8_u32;
    let mut data = [0; FILE_SIZE];
    let hashes = (0..MEMBERS)
        .map(|i| {
            for chunk in data.chunks_exact_mut(4) {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                chunk.copy_from_slice(&seed.to_le_bytes());
            }
            zip.start_file(
                member(i),
                SimpleFileOptions::default()
                    .compression_method(CompressionMethod::Stored)
                    .unix_permissions(file_mode(i)),
            )
            .unwrap();
            zip.write_all(&data).unwrap();
            Sha256::digest(data).into()
        })
        .collect();
    zip.finish().unwrap();
    hashes
}

pub fn installed_matches(path: &Path, hashes: &[[u8; 32]]) -> bool {
    fs::read_dir(path).unwrap().count() == hashes.len()
        && hashes.iter().enumerate().all(|(i, hash)| {
            let file = path.join(member(i));
            let Ok(body) = fs::read(&file) else {
                return false;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                if fs::metadata(file).unwrap().permissions().mode() & 0o7777 != file_mode(i) {
                    return false;
                }
            }
            body.len() == FILE_SIZE && Sha256::digest(&body).as_slice() == hash
        })
}

pub fn negatives(root: &Path, archive: &Path, cancel: &CancellationToken) {
    let rejected = |archive: &Path, limits, reason: &str| {
        let target = TempDir::new_in(root).unwrap();
        let destination = target.path().join("installed");
        let result = extract_zip_atomic(archive, &destination, limits, cancel);
        assert!(
            matches!(&result, Err(NetworkError::UnsafeZip(error)) if error.contains(reason)),
            "expected {reason}: {result:?}"
        );
        assert_eq!(fs::read_dir(target.path()).unwrap().count(), 0);
    };
    let count = preflight_zip_entries(&mut fs::File::open(archive).unwrap(), MEMBERS - 1, cancel);
    assert!(
        matches!(count, Err(NetworkError::UnsafeZip(_))),
        "count cap: {count:?}"
    );
    rejected(
        archive,
        ZipLimits {
            max_expanded_bytes: LIMITS.max_expanded_bytes - 1,
            ..LIMITS
        },
        "expanded size limit",
    );

    for (name, reason) in [
        ("traversal", "../outside.txt"),
        ("symlink", "non-regular archive entry"),
        ("expansion", "expanded size limit"),
    ] {
        let path = root.join(format!("{name}.zip"));
        let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        match name {
            "traversal" => {
                zip.start_file("../outside.txt", options).unwrap();
                zip.write_all(b"not published").unwrap();
            }
            "symlink" => zip.add_symlink("link.txt", "local.txt", options).unwrap(),
            _ => {
                zip.start_file("repeated.txt", options).unwrap();
                zip.write_all(&vec![b'0'; FILE_SIZE * 16]).unwrap();
            }
        }
        zip.finish().unwrap();
        if name == "expansion" {
            assert!(path.metadata().unwrap().len() < 2048);
        }
        rejected(
            &path,
            ZipLimits {
                max_expanded_bytes: FILE_SIZE as u64,
                ..LIMITS
            },
            reason,
        );
        assert!(!root.join("outside.txt").exists());
    }
    let mut end = [0; 22];
    end[..4].copy_from_slice(b"PK\x05\x06");
    let incomplete_eocd = root.join("short-end.zip");
    fs::write(&incomplete_eocd, &end[..21]).unwrap();
    let malformed_zip64 = root.join("invalid-zip64-end.zip");
    let mut locator = [0; 20];
    locator[..4].copy_from_slice(b"PK\x06\x07"); // Claims a ZIP64 record in an empty prefix.
    end[8..12].fill(0xff);
    fs::write(&malformed_zip64, [locator.as_slice(), &end].concat()).unwrap();
    assert!(matches!(
        preflight_zip_entries(
            &mut fs::File::open(incomplete_eocd).unwrap(),
            MEMBERS,
            cancel
        ),
        Err(NetworkError::NotZip)
    ));
    assert!(
        matches!(preflight_zip_entries(&mut fs::File::open(malformed_zip64).unwrap(), MEMBERS, cancel), Err(NetworkError::UnsafeZip(reason)) if reason == "invalid ZIP64 end record")
    );
}
