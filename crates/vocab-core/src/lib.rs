//! Domain rules of the vocabulary review service. No I/O; time is always passed in.

use unicode_normalization::UnicodeNormalization;

/// Where a Word is in its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Tracked,
    Active,
    Known,
}

impl Stage {
    pub const ALL: [Stage; 3] = [Stage::Tracked, Stage::Active, Stage::Known];

    pub fn as_str(self) -> &'static str {
        match self {
            Stage::Tracked => "tracked",
            Stage::Active => "active",
            Stage::Known => "known",
        }
    }

    pub fn parse(name: &str) -> Option<Stage> {
        Stage::ALL.into_iter().find(|stage| stage.as_str() == name)
    }

    /// The stage of a Word on its first Encounter.
    // shortcut: always Active until the encounter threshold lands (later ticket).
    pub fn on_first_encounter() -> Stage {
        Stage::Active
    }
}

/// Normalises a lemma so that Words match regardless of case and Unicode form
/// (ADR 0001): Unicode NFC plus case folding.
pub fn normalise_lemma(lemma: &str) -> String {
    let folded = caseless::default_case_fold_str(&lemma.nfd().collect::<String>());
    folded.nfc().collect()
}
