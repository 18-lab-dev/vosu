use super::*;

const HOST: &str = "2.1.0-alpha.2";

fn package(url: &str) -> Value {
    json!({"url": url, "sha256": "a".repeat(64), "size": 9})
}
fn tool(id: &str) -> Value {
    json!({"id": id, "name": id, "version": "1.0.0", "host": ">=2.1.0-alpha.1",
        "packages": {"any": package("https://example.org/t.zip")}})
}
/// An entry in a shape this host has never seen.
fn future(id: &str) -> Value {
    json!({"id": id, "name": "Future", "version": "3.0.0", "host": ">=2.1.0, <3.0.0",
        "sandbox": {"runtime": "wasm"}, "requires": "anything",
        "packages": {"riscv64-unknown-linux-gnu": {"oci": "https://example.org/x"}}})
}
fn document(tools: &[Value], plugins: &[Value]) -> String {
    json!({"catalog_version": 2, "name": "Fixture", "published": "2026-11-24T00:00:00Z",
        "tools": tools, "plugins": plugins})
    .to_string()
}
fn parse_from(
    source: &str,
    text: &str,
) -> Result<(Vec<String>, Vec<NewerHostEntry>), ValidationError> {
    let source = SourceIdentity::parse(source).unwrap().identity;
    let (catalog, newer) = parse_catalog(text, &source, &Version::parse(HOST).unwrap())?;
    let ids = catalog.entries().map(|(_, entry)| entry.id.clone());
    Ok((ids.collect(), newer))
}
fn rule(text: &str) -> &'static str {
    parse_from("acme/catalog", text).unwrap_err().rule
}

#[test]
fn an_entry_for_a_newer_vosu_is_listed_and_the_rest_of_the_catalog_stays_usable() {
    let text = document(&[future("next"), tool("now")], &[future("acme.next")]);
    // The strict parser alone rejects all of it.
    assert_eq!(Catalog::parse(&text).unwrap_err().rule, "catalog.shape");
    let (usable, newer) = parse_from("acme/catalog", &text).unwrap();
    assert_eq!(usable, ["now"]);
    let listed = |kind, id: &str| NewerHostEntry {
        kind,
        id: id.into(),
        name: "Future".into(),
        version: "3.0.0".into(),
        host: ">=2.1.0, <3.0.0".into(),
    };
    assert_eq!(
        newer,
        [
            listed(InstalledKind::Plugin, "acme.next"),
            listed(InstalledKind::Tool, "next")
        ]
    );
}

#[test]
fn only_a_lower_bound_above_this_version_excuses_an_entry() {
    for (host, newer) in [
        (">=2.1.0-alpha.3", true),
        (">=2.1.0", true),
        ("^2.1", true),
        ("~2.1.0", true),
        ("=2.1.0-alpha.3", true),
        (">2.1.0-alpha.2", true),
        (">2", true),
        (">2.1", true),
        ("3.*", true),
        (">=2.1.0-alpha.1", false),
        // Excluded, but not because this vosu is too old.
        ("<2", false),
        ("^1", false),
        (">1", false),
        (">2.0.9", false),
        (">=2.0.0, <3.0.0", false),
        ("*", false),
        ("newer please", false),
    ] {
        let application = Version::parse(HOST).unwrap();
        assert_eq!(host_is_newer(host, &application), newer, "{host}");
        // Without the excuse the unknown shape rejects the whole catalog.
        let mut entry = future("next");
        entry["host"] = json!(host);
        assert_eq!(
            parse_from("acme/catalog", &document(&[entry], &[])).is_ok(),
            newer,
            "{host}"
        );
    }
}

#[test]
fn a_newer_entry_never_relaxes_the_checks_on_anything_else() {
    // Its own identity must be complete and well-formed.
    for (key, value) in [
        ("id", json!("../escape")),
        ("id", Value::Null),
        ("name", json!(" ")),
        ("version", json!("soon")),
    ] {
        let mut entry = future("next");
        entry[key] = value;
        parse_from("acme/catalog", &document(&[entry], &[])).unwrap_err();
    }
    // Neighbours: digest, URL, unknown key and unknown top-level key.
    let mut digest = tool("now");
    digest["packages"]["any"]["sha256"] = json!("abc");
    let error = parse_from("acme/catalog", &document(&[future("next"), digest], &[])).unwrap_err();
    assert_eq!(
        (error.rule, error.pointer.as_str()),
        ("catalog.sha256", "/tools/1/packages/any/sha256")
    );
    let mut url = tool("now");
    url["packages"]["any"] = package("http://example.org/t.zip");
    assert_eq!(
        rule(&document(&[future("next"), url], &[])),
        "catalog.https"
    );
    let mut unknown = tool("now");
    unknown["sandbox"] = json!({});
    assert_eq!(
        rule(&document(&[future("next"), unknown], &[])),
        "catalog.shape"
    );
    // A tool with a backend is an ordinary entry since 2.0.0-alpha.3.
    let mut backend = tool("now");
    backend["backend"] = json!({});
    backend["host"] = json!(">=2.0.0-alpha.3");
    backend["packages"] = json!({"x86_64-unknown-linux-gnu": package("https://example.org/t.zip")});
    backend["packages"]["x86_64-unknown-linux-gnu"]["backend_sha256"] = json!("a".repeat(64));
    let entry = document(&[backend], &[]);
    let source = SourceIdentity::parse("acme/catalog").unwrap().identity;
    let on = |version: &str| parse_catalog(&entry, &source, &Version::parse(version).unwrap());
    let (catalog, newer) = on("2.0.0-alpha.3").unwrap();
    assert!(catalog.tools[0].backend.is_some() && newer.is_empty());
    // A vosu from before backends only lists it.
    assert_eq!(on("2.0.0-alpha.2").unwrap().1.len(), 1);
    let mut top: Value = serde_json::from_str(&document(&[future("next")], &[])).unwrap();
    top["signature"] = json!("none");
    assert_eq!(rule(&top.to_string()), "catalog.shape");
    // Its id is still taken.
    assert_eq!(
        rule(&document(&[future("next"), tool("next")], &[])),
        "catalog.duplicate-id"
    );
    let mut claim = tool("now");
    claim["replaces"] = json!(["next"]);
    assert_eq!(
        rule(&document(&[future("next"), claim], &[])),
        "catalog.replaces"
    );
}

#[test]
fn official_ids_stay_reserved_for_official_sources() {
    let text = document(&[], &[future("vosu.next")]);
    assert_eq!(rule(&text), "catalog.newer-host-id");
    let (_, newer) = parse_from("18-lab-dev/vosu-tools", &text).unwrap();
    assert_eq!(newer[0].id, "vosu.next");
    assert_eq!(
        rule(&document(&[], &[future("vosu.play.next")])),
        "manifest.id"
    );
}
