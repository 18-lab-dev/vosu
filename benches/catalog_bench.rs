#![expect(clippy::disallowed_methods, reason = "private benchmark fixture files")]

#[path = "support/catalog_fixture.rs"]
mod fixture;
#[path = "support/io_fixture.rs"]
mod io_fixture;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use std::{
    fs,
    hint::black_box,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;
use vosu_net::streaming::{extract_zip_atomic, preflight_zip_entries};
use vosu_plugin_api::manifest::PackageManifest;

fn bench(c: &mut Criterion) {
    let (catalog, sources) = fixture::catalog();
    let candidates = fixture::candidates(&catalog, &sources);
    assert_eq!(candidates.len(), fixture::CANDIDATES);
    let mut sensitivity = fixture::solve(&candidates);
    assert!(fixture::correct_plan(&sensitivity), "{sensitivity:?}");
    sensitivity.edges.pop();
    assert!(
        !fixture::correct_plan(&sensitivity),
        "a dropped edge must fail"
    );

    let documents: Vec<_> = (0..fixture::CANDIDATES).map(fixture::manifest).collect();
    for (i, text) in documents.iter().enumerate() {
        assert!(fixture::correct_manifest(
            i,
            &PackageManifest::parse(text).unwrap()
        ));
    }
    let malformed = documents[0].replace("app.html", "../app.html");
    assert!(PackageManifest::parse(&malformed).is_err());

    let mut group = c.benchmark_group("catalog");
    group.bench_function("resolve_128_candidates", |b| {
        b.iter(|| black_box(fixture::solve(black_box(&candidates))))
    });
    group.bench_function("validate_128_manifests", |b| {
        b.iter(|| {
            for text in &documents {
                black_box(PackageManifest::parse(black_box(text)).unwrap());
            }
        });
    });
    group.finish();

    let root = TempDir::new().unwrap();
    io_fixture::report("zip", root.path());
    let archive = root.path().join("fixture.zip");
    let hashes = fixture::zip_fixture(&archive);
    let cancel = CancellationToken::new();
    assert_eq!(
        preflight_zip_entries(
            &mut fs::File::open(&archive).unwrap(),
            fixture::MEMBERS,
            &cancel
        )
        .unwrap(),
        fixture::MEMBERS as u64
    );
    fixture::negatives(root.path(), &archive, &cancel);

    let sensitivity = root.path().join("sensitivity");
    extract_zip_atomic(&archive, &sensitivity, fixture::LIMITS, &cancel).unwrap();
    assert!(fixture::installed_matches(&sensitivity, &hashes));
    fs::remove_file(sensitivity.join("asset-007.dat")).unwrap();
    assert!(
        !fixture::installed_matches(&sensitivity, &hashes),
        "a skipped ZIP member must fail"
    );
    fs::remove_dir_all(sensitivity).unwrap();

    let mut group = c.benchmark_group("zip");
    group.bench_function("preflight_4mib_256_entries", |b| {
        b.iter_batched_ref(
            || fs::File::open(&archive).unwrap(),
            |file| black_box(preflight_zip_entries(file, fixture::MEMBERS, &cancel).unwrap()),
            BatchSize::PerIteration,
        );
    });
    group.bench_function("extract_4mib_256_entries", |b| {
        b.iter_custom(|iters| {
            let mut time = Duration::ZERO;
            for _ in 0..iters {
                let dir = TempDir::new_in(root.path()).unwrap();
                let destination = dir.path().join("installed");
                let start = Instant::now();
                let result = extract_zip_atomic(&archive, &destination, fixture::LIMITS, &cancel);
                time += start.elapsed();
                result.unwrap();
                assert!(fixture::installed_matches(&destination, &hashes));
            }
            time
        });
    });
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
