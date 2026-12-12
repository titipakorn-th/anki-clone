mod common;

use chrono::{DateTime, Duration, Utc};
use common::{encounter, TestApp};
use sqlx::PgPool;
use tonic::Code;
use vocab_proto::v1::{
    GetDueWordsRequest, Grade, ListWordsRequest, RecordEncounterRequest, SubmitReviewRequest,
    UpdateSettingsRequest,
};
use vocab_server::Clock;

fn due(learner: &str) -> GetDueWordsRequest {
    GetDueWordsRequest {
        learner_id: learner.into(),
        ..Default::default()
    }
}

fn review(learner: &str, lemma: &str, grade: Grade, request_id: &str) -> SubmitReviewRequest {
    SubmitReviewRequest {
        learner_id: learner.into(),
        target_language: "fr".into(),
        lemma: lemma.into(),
        grade: grade as i32,
        request_id: request_id.into(),
    }
}

impl TestApp {
    async fn encounter(&mut self, learner: &str, lemma: &str) {
        self.client
            .record_encounter(encounter(learner, lemma))
            .await
            .unwrap();
    }

    async fn set_threshold(&mut self, learner: &str, threshold: u32) {
        let request = UpdateSettingsRequest {
            learner_id: learner.into(),
            encounter_threshold: Some(threshold),
            ..Default::default()
        };
        self.client.update_settings(request).await.unwrap();
    }

    async fn due_lemmas(&mut self, request: GetDueWordsRequest) -> Vec<String> {
        let words = self
            .client
            .get_due_words(request)
            .await
            .unwrap()
            .into_inner()
            .words;
        words.into_iter().map(|w| w.word.unwrap().lemma).collect()
    }

    /// Reviews a Word and returns how long until it is next due.
    async fn submit(&mut self, request: SubmitReviewRequest) -> Duration {
        let due_at = self
            .client
            .submit_review(request)
            .await
            .unwrap()
            .into_inner()
            .next_due_at
            .unwrap();
        at(due_at) - self.clock.now()
    }

    async fn next_due_at(&mut self, learner: &str, lemma: &str) -> DateTime<Utc> {
        let words = self
            .client
            .list_words(ListWordsRequest {
                learner_id: learner.into(),
                ..Default::default()
            })
            .await
            .unwrap()
            .into_inner()
            .words;
        let word = words.into_iter().find(|w| w.lemma == lemma).unwrap();
        at(word.next_due_at.unwrap())
    }
}

fn at(timestamp: prost_types::Timestamp) -> DateTime<Utc> {
    DateTime::from_timestamp(timestamp.seconds, timestamp.nanos as u32).unwrap()
}

#[sqlx::test]
async fn a_newly_active_word_is_due_as_a_new_word(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    let request = RecordEncounterRequest {
        sentence: Some("Je mange du pain.".into()),
        meanings: vec!["bread".into()],
        ..encounter("ada", "pain")
    };
    app.client.record_encounter(request).await.unwrap();

    let words = app
        .client
        .get_due_words(due("ada"))
        .await
        .unwrap()
        .into_inner()
        .words;
    assert_eq!(words.len(), 1);
    let word = words[0].word.as_ref().unwrap();
    assert_eq!(word.lemma, "pain");
    assert_eq!(word.meanings, ["bread"]);
    assert_eq!(words[0].recent_sentences, ["Je mange du pain."]);
}

#[sqlx::test]
async fn due_words_carry_the_most_recent_sentences_newest_first(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    for sentence in [Some("one"), None, Some("two"), Some("three"), Some("four")] {
        let request = RecordEncounterRequest {
            sentence: sentence.map(Into::into),
            ..encounter("ada", "pain")
        };
        app.client.record_encounter(request).await.unwrap();
    }
    let words = app
        .client
        .get_due_words(due("ada"))
        .await
        .unwrap()
        .into_inner()
        .words;
    assert_eq!(words[0].recent_sentences, ["four", "three", "two"]);
}

#[sqlx::test]
async fn after_good_a_word_is_not_due_until_its_scheduled_date(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.encounter("ada", "pain").await;

    let interval = app.submit(review("ada", "pain", Grade::Good, "r1")).await;
    assert!(interval > Duration::zero());
    assert!(app.due_lemmas(due("ada")).await.is_empty());
    assert_eq!(
        app.next_due_at("ada", "pain").await,
        app.clock.now() + interval
    );

    app.clock.advance(interval - Duration::milliseconds(1));
    assert!(app.due_lemmas(due("ada")).await.is_empty());
    app.clock.advance(Duration::milliseconds(1));
    assert_eq!(app.due_lemmas(due("ada")).await, ["pain"]);
}

#[sqlx::test]
async fn again_schedules_sooner_than_easy(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.encounter("ada", "pain").await;
    app.encounter("ada", "vin").await;
    let again = app.submit(review("ada", "pain", Grade::Again, "r1")).await;
    let easy = app.submit(review("ada", "vin", Grade::Easy, "r2")).await;
    assert!(
        again < easy,
        "again {again} should be sooner than easy {easy}"
    );
}

#[sqlx::test]
async fn reviewed_words_come_first_most_overdue_first(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    for lemma in ["chat", "chien", "pain", "vin"] {
        app.encounter("ada", lemma).await;
    }
    // "chien" gets the shorter interval, so by the time both are due it is the more overdue.
    let short = app.submit(review("ada", "chien", Grade::Hard, "r1")).await;
    let long = app.submit(review("ada", "vin", Grade::Easy, "r2")).await;
    assert!(short < long);
    app.clock.advance(long);

    assert_eq!(
        app.due_lemmas(due("ada")).await,
        ["chien", "vin", "chat", "pain"]
    );
}

#[sqlx::test]
async fn max_count_caps_and_target_language_filters(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    for lemma in ["chat", "chien", "pain"] {
        app.encounter("ada", lemma).await;
    }
    let english = RecordEncounterRequest {
        target_language: "en".into(),
        ..encounter("ada", "bread")
    };
    app.client.record_encounter(english).await.unwrap();

    let capped = GetDueWordsRequest {
        max_count: 2,
        ..due("ada")
    };
    assert_eq!(app.due_lemmas(capped).await, ["chat", "chien"]);
    let english = GetDueWordsRequest {
        target_language: "en".into(),
        ..due("ada")
    };
    assert_eq!(app.due_lemmas(english).await, ["bread"]);

    // The cap also counts reviewed words: one reviewed and due fills a cap of one.
    let interval = app.submit(review("ada", "pain", Grade::Again, "r1")).await;
    app.clock.advance(interval);
    let one = GetDueWordsRequest {
        max_count: 1,
        ..due("ada")
    };
    assert_eq!(app.due_lemmas(one).await, ["pain"]);
}

#[sqlx::test]
async fn getting_due_words_twice_changes_nothing(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    for lemma in ["chat", "pain"] {
        app.encounter("ada", lemma).await;
    }
    let interval = app.submit(review("ada", "pain", Grade::Again, "r1")).await;
    app.clock.advance(interval);

    let first = app
        .client
        .get_due_words(due("ada"))
        .await
        .unwrap()
        .into_inner();
    let second = app
        .client
        .get_due_words(due("ada"))
        .await
        .unwrap()
        .into_inner();
    assert_eq!(first, second);
    assert_eq!(first.words.len(), 2);
}

#[sqlx::test]
async fn due_words_for_unknown_learner_is_empty(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    assert!(app.due_lemmas(due("nobody")).await.is_empty());
}

#[sqlx::test]
async fn repeated_review_request_id_moves_the_schedule_once(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.encounter("ada", "pain").await;
    let first = app.submit(review("ada", "pain", Grade::Good, "r1")).await;
    let due_at = app.next_due_at("ada", "pain").await;

    app.clock.advance(first);
    let retry = app.submit(review("ada", "pain", Grade::Easy, "r1")).await;
    assert_eq!(app.clock.now() + retry, due_at);
    assert_eq!(app.next_due_at("ada", "pain").await, due_at);
    assert_eq!(app.due_lemmas(due("ada")).await, ["pain"]);
}

#[sqlx::test]
async fn an_encounter_does_not_change_the_next_due_date(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.encounter("ada", "pain").await;
    app.submit(review("ada", "pain", Grade::Good, "r1")).await;
    let due_at = app.next_due_at("ada", "pain").await;

    app.clock.advance(Duration::hours(1));
    app.encounter("ada", "pain").await;
    assert_eq!(app.next_due_at("ada", "pain").await, due_at);
}

#[sqlx::test]
async fn reviewing_an_unknown_word_is_rejected(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.encounter("ada", "pain").await;
    let status = app
        .client
        .submit_review(review("ada", "vin", Grade::Good, "r1"))
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::NotFound);
    let status = app
        .client
        .submit_review(review("nobody", "pain", Grade::Good, "r1"))
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::NotFound);
}

#[sqlx::test]
async fn invalid_reviews_are_rejected(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.encounter("ada", "pain").await;
    let invalid = [
        review("ada", "pain", Grade::Unspecified, "r1"),
        SubmitReviewRequest {
            grade: 99,
            ..review("ada", "pain", Grade::Good, "r1")
        },
        review("ada", "pain", Grade::Good, ""),
        review("ada", "", Grade::Good, "r1"),
        review("", "pain", Grade::Good, "r1"),
    ];
    for request in invalid {
        let status = app.client.submit_review(request.clone()).await.unwrap_err();
        assert_eq!(status.code(), Code::InvalidArgument, "{request:?}");
    }
    let status = app.client.get_due_words(due("")).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);

    // None of the rejected reviews touched the schedule: the word is still New.
    assert_eq!(app.due_lemmas(due("ada")).await, ["pain"]);
    app.submit(review("ada", "pain", Grade::Good, "r1")).await;
    assert!(app.due_lemmas(due("ada")).await.is_empty());
}

#[sqlx::test]
async fn new_words_come_oldest_activated_first(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.set_threshold("ada", 2).await;
    app.encounter("ada", "chat").await; // created first, still Tracked
    app.clock.advance(Duration::minutes(1));
    app.encounter("ada", "pain").await;
    app.encounter("ada", "pain").await; // reaches the threshold: Active now
    assert_eq!(app.due_lemmas(due("ada")).await, ["pain"]);

    app.clock.advance(Duration::minutes(1));
    app.encounter("ada", "chat").await; // Active a minute after "pain"
    assert_eq!(app.due_lemmas(due("ada")).await, ["pain", "chat"]);
    assert_eq!(app.next_due_at("ada", "chat").await, app.clock.now());

    app.clock.advance(Duration::minutes(1));
    app.encounter("ada", "vin").await;
    app.set_threshold("ada", 1).await; // lowering the threshold activates "vin" now
    assert_eq!(app.due_lemmas(due("ada")).await, ["pain", "chat", "vin"]);
    assert_eq!(app.next_due_at("ada", "vin").await, app.clock.now());
}

#[sqlx::test]
async fn reviewing_a_tracked_word_is_rejected(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.set_threshold("ada", 2).await;
    app.encounter("ada", "pain").await;
    assert!(app.due_lemmas(due("ada")).await.is_empty());

    let status = app
        .client
        .submit_review(review("ada", "pain", Grade::Good, "r1"))
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::FailedPrecondition);

    // The rejected request id was not used up: once Active, the same id schedules the Word.
    app.encounter("ada", "pain").await;
    app.submit(review("ada", "pain", Grade::Good, "r1")).await;
    assert!(app.due_lemmas(due("ada")).await.is_empty());
}
