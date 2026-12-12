mod common;

use chrono::{DateTime, Duration, Utc};
use common::{encounter, TestApp};
use sqlx::PgPool;
use tonic::Code;
use vocab_proto::v1::{
    DeleteWordRequest, GetDueWordsRequest, Grade, ListWordsRequest, MarkKnownRequest,
    ReactivateRequest, RecordEncounterRequest, Stage, SubmitReviewRequest, UpdateSettingsRequest,
    Word,
};
use vocab_server::Clock;

fn known(learner: &str, lemma: &str) -> MarkKnownRequest {
    MarkKnownRequest {
        learner_id: learner.into(),
        target_language: "fr".into(),
        lemma: lemma.into(),
    }
}

fn reactivate(learner: &str, lemma: &str) -> ReactivateRequest {
    ReactivateRequest {
        learner_id: learner.into(),
        target_language: "fr".into(),
        lemma: lemma.into(),
    }
}

fn delete(learner: &str, lemma: &str) -> DeleteWordRequest {
    DeleteWordRequest {
        learner_id: learner.into(),
        target_language: "fr".into(),
        lemma: lemma.into(),
    }
}

fn at(timestamp: prost_types::Timestamp) -> DateTime<Utc> {
    DateTime::from_timestamp(timestamp.seconds, timestamp.nanos as u32).unwrap()
}

impl TestApp {
    async fn encounter(&mut self, request: RecordEncounterRequest) -> Word {
        let response = self.client.record_encounter(request).await.unwrap();
        response.into_inner().word.unwrap()
    }

    async fn due_lemmas(&mut self, learner: &str) -> Vec<String> {
        let request = GetDueWordsRequest {
            learner_id: learner.into(),
            ..Default::default()
        };
        let words = self.client.get_due_words(request).await.unwrap();
        let words = words.into_inner().words;
        words.into_iter().map(|w| w.word.unwrap().lemma).collect()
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

    /// Reviews a Word and returns how long until it is next due.
    async fn review(
        &mut self,
        learner: &str,
        lemma: &str,
        grade: Grade,
        request_id: &str,
    ) -> Duration {
        let request = SubmitReviewRequest {
            learner_id: learner.into(),
            target_language: "fr".into(),
            lemma: lemma.into(),
            grade: grade as i32,
            request_id: request_id.into(),
        };
        let response = self.client.submit_review(request).await.unwrap();
        at(response.into_inner().next_due_at.unwrap()) - self.clock.now()
    }
}

#[sqlx::test]
async fn a_known_word_is_never_due_and_still_collects_encounters(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.encounter(encounter("ada", "pain")).await;
    app.encounter(encounter("ada", "vin")).await;
    let interval = app.review("ada", "pain", Grade::Good, "r1").await;

    let word = app.client.mark_known(known("ada", "Pain")).await.unwrap();
    let word = word.into_inner().word.unwrap();
    assert_eq!(word.stage(), Stage::Known);
    assert_eq!(word.next_due_at, None);
    app.client.mark_known(known("ada", "vin")).await.unwrap(); // a New word

    app.clock.advance(interval * 10);
    assert!(app.due_lemmas("ada").await.is_empty());

    let word = app.encounter(encounter("ada", "pain")).await;
    assert_eq!(word.stage(), Stage::Known);
    assert_eq!(word.encounter_count, 2);
    assert!(app.due_lemmas("ada").await.is_empty());
}

#[sqlx::test]
async fn a_reactivated_word_is_due_now_and_keeps_its_review_history(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.encounter(encounter("ada", "pain")).await;
    app.encounter(encounter("ada", "vin")).await;
    for request_id in ["p1", "p2", "p3"] {
        let interval = app.review("ada", "pain", Grade::Good, request_id).await;
        app.clock.advance(interval);
    }
    app.client.mark_known(known("ada", "pain")).await.unwrap();
    app.client.mark_known(known("ada", "vin")).await.unwrap();

    let word = app
        .client
        .reactivate(reactivate("ada", "pain"))
        .await
        .unwrap();
    let word = word.into_inner().word.unwrap();
    assert_eq!(word.stage(), Stage::Active);
    assert_eq!(at(word.next_due_at.unwrap()), app.clock.now());
    assert_eq!(app.due_lemmas("ada").await, ["pain"]);

    // Its earlier reviews put the next due date later than a New word's after the same grade.
    app.encounter(encounter("ada", "chat")).await;
    let reactivated = app.review("ada", "pain", Grade::Good, "p4").await;
    let new_word = app.review("ada", "chat", Grade::Good, "c1").await;
    assert!(reactivated > new_word);
}

#[sqlx::test]
async fn a_reactivated_word_never_reviewed_is_due_as_a_new_word(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.encounter(encounter("ada", "pain")).await;
    app.client.mark_known(known("ada", "pain")).await.unwrap();
    app.client
        .reactivate(reactivate("ada", "pain"))
        .await
        .unwrap();
    assert_eq!(app.due_lemmas("ada").await, ["pain"]);
}

#[sqlx::test]
async fn a_deleted_word_disappears_and_comes_back_without_history(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    let set_threshold = UpdateSettingsRequest {
        learner_id: "ada".into(),
        encounter_threshold: Some(2),
        ..Default::default()
    };
    app.client.update_settings(set_threshold).await.unwrap();
    let with_meaning = RecordEncounterRequest {
        meanings: vec!["bread".into()],
        ..encounter("ada", "pain")
    };
    app.encounter(with_meaning.clone()).await;
    app.encounter(with_meaning).await;
    app.encounter(RecordEncounterRequest {
        deliberate: true,
        ..encounter("ada", "vin")
    })
    .await;
    app.review("ada", "vin", Grade::Good, "v1").await;
    for request_id in ["p1", "p2"] {
        let interval = app.review("ada", "pain", Grade::Good, request_id).await;
        app.clock.advance(interval);
    }
    assert_eq!(app.due_lemmas("ada").await, ["vin", "pain"]);

    app.client.delete_word(delete("ada", "PAIN")).await.unwrap();
    let lemmas: Vec<String> = app
        .words("ada")
        .await
        .into_iter()
        .map(|w| w.lemma)
        .collect();
    assert_eq!(lemmas, ["vin"]);
    assert_eq!(app.due_lemmas("ada").await, ["vin"]);

    // Met again, it is a new Tracked word subject to the encounter threshold.
    let word = app.encounter(encounter("ada", "pain")).await;
    assert_eq!(word.stage(), Stage::Tracked);
    assert_eq!(word.encounter_count, 1);
    assert!(word.meanings.is_empty());
    assert_eq!(app.due_lemmas("ada").await, ["vin"]);

    let word = app.encounter(encounter("ada", "pain")).await;
    assert_eq!(word.stage(), Stage::Active);
    assert_eq!(app.due_lemmas("ada").await, ["vin", "pain"]);
    // No earlier reviews: after the same grade it is due when a New word is, and its old
    // request ids are free again.
    app.encounter(RecordEncounterRequest {
        deliberate: true,
        ..encounter("ada", "chat")
    })
    .await;
    let reactivated = app.review("ada", "pain", Grade::Good, "p1").await;
    let new_word = app.review("ada", "chat", Grade::Good, "c1").await;
    assert_eq!(reactivated, new_word);
}

#[sqlx::test]
async fn stage_changes_other_than_active_and_known_are_rejected(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    let set_threshold = UpdateSettingsRequest {
        learner_id: "ada".into(),
        encounter_threshold: Some(2),
        ..Default::default()
    };
    app.client.update_settings(set_threshold).await.unwrap();
    app.encounter(encounter("ada", "chat")).await; // Tracked
    app.encounter(RecordEncounterRequest {
        deliberate: true,
        ..encounter("ada", "pain")
    })
    .await; // Active

    for lemma in ["chat", "pain"] {
        let status = app
            .client
            .reactivate(reactivate("ada", lemma))
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::FailedPrecondition, "{lemma}");
    }
    // A Tracked word has never been Active, so it cannot become Known.
    let status = app
        .client
        .mark_known(known("ada", "chat"))
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::FailedPrecondition);
    let stages: Vec<Stage> = app.words("ada").await.iter().map(Word::stage).collect();
    assert_eq!(stages, [Stage::Tracked, Stage::Active]);
    assert_eq!(app.due_lemmas("ada").await, ["pain"]);
}

#[sqlx::test]
async fn acting_on_an_unknown_word_is_rejected(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.encounter(encounter("ada", "pain")).await;
    for (learner, lemma) in [("ada", "vin"), ("nobody", "pain")] {
        let status = app
            .client
            .mark_known(known(learner, lemma))
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::NotFound);
        let status = app
            .client
            .reactivate(reactivate(learner, lemma))
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::NotFound);
        let status = app
            .client
            .delete_word(delete(learner, lemma))
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::NotFound);
    }
    let other_language = DeleteWordRequest {
        target_language: "en".into(),
        ..delete("ada", "pain")
    };
    let status = app.client.delete_word(other_language).await.unwrap_err();
    assert_eq!(status.code(), Code::NotFound);
    assert_eq!(app.due_lemmas("ada").await, ["pain"]);
}

#[sqlx::test]
async fn invalid_lifecycle_requests_are_rejected(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.encounter(encounter("ada", "pain")).await;
    for (learner, language, lemma) in [("", "fr", "pain"), ("ada", "", "pain"), ("ada", "fr", " ")]
    {
        let request = MarkKnownRequest {
            learner_id: learner.into(),
            target_language: language.into(),
            lemma: lemma.into(),
        };
        let status = app.client.mark_known(request.clone()).await.unwrap_err();
        assert_eq!(status.code(), Code::InvalidArgument, "{request:?}");
        let status = app
            .client
            .reactivate(ReactivateRequest {
                learner_id: request.learner_id.clone(),
                target_language: request.target_language.clone(),
                lemma: request.lemma.clone(),
            })
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::InvalidArgument, "{request:?}");
        let status = app
            .client
            .delete_word(DeleteWordRequest {
                learner_id: request.learner_id,
                target_language: request.target_language,
                lemma: request.lemma,
            })
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::InvalidArgument);
    }
    assert_eq!(app.due_lemmas("ada").await, ["pain"]);
}
