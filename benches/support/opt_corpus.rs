#[path = "opt_digest.rs"]
mod opt_digest;
pub use opt_digest::digest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corpus {
    Primary,
    Secondary,
}

impl Corpus {
    pub const BOTH: [Self; 2] = [Self::Primary, Self::Secondary];

    fn selected() -> Self {
        match std::env::var("VOSU_BENCH_CORPUS") {
            Err(std::env::VarError::NotPresent) => Self::Primary,
            Ok(value) if value == "primary" => Self::Primary,
            Ok(value) if value == "secondary" => Self::Secondary,
            other => panic!("expected primary or secondary VOSU_BENCH_CORPUS, got {other:?}"),
        }
    }
}

pub fn select(bench: &str, fixture: &[u8], expected: &str) -> Corpus {
    let actual = digest(fixture);
    assert_eq!(
        actual, expected,
        "{bench} primary + secondary corpus SHA-256"
    );
    eprintln!("CORPUS {bench} sha256={actual}");
    let selected = Corpus::selected();
    let name = match selected {
        Corpus::Primary => "primary",
        Corpus::Secondary => "secondary",
    };
    eprintln!("CORPUS_SELECTED {bench} {name}");
    selected
}
