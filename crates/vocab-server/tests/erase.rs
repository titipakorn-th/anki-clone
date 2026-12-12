mod common;

use common::{encounter, TestApp};
use sqlx::PgPool;
use tonic::Code;
use vocab_proto::v1::{
    EraseLearnerRequest, GetDueWordsRequest, GetSettingsRequest, Grade, ListWordsRequest,
    RecordEncounterRequest, Settings, Stage, SubmitReviewRequest, UpdateSettingsRequest, Word,
};

fn erase(learner: &str) -> EraseLearnerRequest {
    EraseLearnerRequest {
        learner_id: learner.into(),
    }
}

fn review(learner: &str, lemma: &str, request_id: &str) -> SubmitReviewRequest {
    SubmitReviewRequest {
        learner_id: learner.into(),
        target_language: "fr".into(),
        lemma: lemma.into(),
        grade: Grade::Easy as i32,
        request_id: request_id.into(),
    }
}

/// An encounter carrying a sentence, a meaning and a request id.
fn full_encounter(learner: &str, lemma: &str, request_id: &str) -> RecordEncounterRequest {
    RecordEncounterRequest {
        sentence: Some(format!("{lemma} in a sentence")),
        meanings: vec![format!("{lemma} meaning")],
        request_id: Some(request_id.into()),
        ..encounter(learner, lemma)
    }
}

impl TestApp {
    /// Seeds every kind of learner data: every setting, Tracked and Active Words, meanings,
    /// Encounters (with sentences and request ids) and Reviews. Any new kind of learner data
    /// must be seeded here too, so the erase tests prove it goes.
    async fn seed(&mut self, learner: &str) {
        let settings = UpdateSettingsRequest {
            learner_id: learner.into(),
            encounter_threshold: Some(2),
            daily_new_word_limit: Some(5),
            timezone: Some("Asia/Tokyo".into()),
            target_retention: Some(0.8),
        };
        self.client.update_settings(settings).await.unwrap();
        // "chat" stays Tracked; "pain" and "vin" become Active.
        for (lemma, request_id) in [
            ("chat", "e1"),
            ("pain", "e2"),
            ("pain", "e3"),
            ("vin", "e4"),
        ] {
            self.client
                .record_encounter(full_encounter(learner, lemma, request_id))
                .await
                .unwrap();
        }
        let deliberate = RecordEncounterRequest {
            deliberate: true,
            ..encounter(learner, "vin")
        };
        self.client.record_encounter(deliberate).await.unwrap();
        self.client
            .submit_review(review(learner, "pain", "r1"))
            .await
            .unwrap();
    }

    async fn words(&mut self, learner: &str) -> Vec<Word> {
        let request = ListWordsRequest {
            learner_id: learner.into(),
            ..Default::default()
        };
        self.client
            .list_words(request)
            .await
            .unwrap()
            .into_inner()
            .words
    }

    async fn due_count(&mut self, learner: &str) -> usize {
        let request = GetDueWordsRequest {
            learner_id: learner.into(),
            ..Default::default()
        };
        let response = self.client.get_due_words(request).await.unwrap();
        response.into_inner().words.len()
    }

    async fn settings(&mut self, learner: &str) -> Settings {
        let request = GetSettingsRequest {
            learner_id: learner.into(),
        };
        let response = self.client.get_settings(request).await.unwrap();
        response.into_inner().settings.unwrap()
    }
}

#[sqlx::test]
async fn erasing_a_learner_removes_all_their_data(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.seed("ada").await;
    let defaults = app.settings("nobody").await;
    let seeded = app.settings("ada").await;
    // Every setting differs from its default, so a setting that survived erasure would show.
    assert_ne!(seeded.encounter_threshold, defaults.encounter_threshold);
    assert_ne!(seeded.daily_new_word_limit, defaults.daily_new_word_limit);
    assert_ne!(seeded.timezone, defaults.timezone);
    assert_ne!(seeded.target_retention, defaults.target_retention);
    assert_eq!(app.words("ada").await.len(), 3);

    app.client.erase_learner(erase("ada")).await.unwrap();

    assert!(app.words("ada").await.is_empty());
    assert_eq!(app.due_count("ada").await, 0);
    assert_eq!(app.settings("ada").await, defaults);

    // No Encounter or Review survives to deduplicate against: the same request ids count afresh,
    // and the Word starts over with no meanings from before.
    let word = app
        .client
        .record_encounter(encounter_with_id("ada", "pain", "e2"))
        .await
        .unwrap()
        .into_inner()
        .word
        .unwrap();
    assert_eq!(word.stage(), Stage::Active, "default threshold applies");
    assert_eq!(word.encounter_count, 1);
    assert!(word.meanings.is_empty());
    assert_eq!(app.due_count("ada").await, 1);
    app.client
        .submit_review(review("ada", "pain", "r1"))
        .await
        .unwrap();
    assert_eq!(
        app.due_count("ada").await,
        0,
        "r1 was scheduled, not replayed"
    );
}

fn encounter_with_id(learner: &str, lemma: &str, request_id: &str) -> RecordEncounterRequest {
    RecordEncounterRequest {
        request_id: Some(request_id.into()),
        ..encounter(learner, lemma)
    }
}

#[sqlx::test]
async fn erasing_a_learner_leaves_other_learners_untouched(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.seed("ada").await;
    app.seed("bob").await;
    let bob_words = app.words("bob").await;
    let bob_settings = app.settings("bob").await;
    let bob_due = app.due_count("bob").await;

    app.client.erase_learner(erase("ada")).await.unwrap();

    assert_eq!(app.words("bob").await, bob_words);
    assert_eq!(app.settings("bob").await, bob_settings);
    assert_eq!(app.due_count("bob").await, bob_due);
    // Bob's request ids still deduplicate.
    let retry = app
        .client
        .record_encounter(full_encounter("bob", "chat", "e1"))
        .await
        .unwrap()
        .into_inner()
        .word
        .unwrap();
    assert_eq!(retry.encounter_count, 1);
}

#[sqlx::test]
async fn erasing_twice_or_an_unknown_learner_succeeds(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.seed("ada").await;

    app.client.erase_learner(erase("ada")).await.unwrap();
    app.client.erase_learner(erase("ada")).await.unwrap();
    app.client.erase_learner(erase("nobody")).await.unwrap();

    assert!(app.words("ada").await.is_empty());
    assert!(app.words("nobody").await.is_empty());
}

#[sqlx::test]
async fn erasing_without_a_learner_id_is_rejected(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    let status = app.client.erase_learner(erase(" ")).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
}
