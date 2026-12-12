//! Domain rules of the vocabulary review service. No I/O; time is always passed in.

use unicode_normalization::UnicodeNormalization;

pub mod review;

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

    /// The stage a Word moves to given its encounters: a Tracked Word becomes Active once its
    /// encounter count reaches the encounter threshold, or at once on a deliberate encounter.
    /// No other stage changes through encounters, so an Active Word never goes back to Tracked.
    pub fn after_encounters(
        self,
        encounter_count: u32,
        encounter_threshold: u32,
        deliberate: bool,
    ) -> Stage {
        match self {
            Stage::Tracked if deliberate || encounter_count >= encounter_threshold => Stage::Active,
            stage => stage,
        }
    }
}

/// The encounter threshold of a new learner.
pub const DEFAULT_ENCOUNTER_THRESHOLD: u32 = 1;

/// Whether a learner may set this encounter threshold: a Word needs at least one encounter.
pub fn is_valid_encounter_threshold(encounter_threshold: u32) -> bool {
    encounter_threshold >= 1
}

/// Normalises a lemma so that Words match regardless of case and Unicode form
/// (ADR 0001): Unicode NFC plus case folding.
pub fn normalise_lemma(lemma: &str) -> String {
    let folded = caseless::default_case_fold_str(&lemma.nfd().collect::<String>());
    folded.nfc().collect()
}
