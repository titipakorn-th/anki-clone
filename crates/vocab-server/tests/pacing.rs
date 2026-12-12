//! The daily new-word limit, the learner's timezone and target retention.

mod common;

use chrono::{DateTime, Duration, Utc};
use common::{encounter, TestApp};
use sqlx::PgPool;
use tonic::Code;
use vocab_proto::v1::{
    GetDueWordsRequest, GetSettingsRequest, Grade, Settings, SubmitReviewRequest,
    UpdateSettingsRequest,
};
use vocab_server::Clock;

impl TestApp {
    async fn encounter_all(&mut self, learner: &str, lemmas: &[&str]) {
        for lemma in lemmas {
            self.client
                .record_encounter(encounter(learner, lemma))
                .await
                .unwrap();
        }
    }

    async fn update(&mut self, request: UpdateSettingsRequest) -> Settings {
        let response = self.client.update_settings(request).await.unwrap();
        response.into_inner().settings.unwrap()
    }

    async fn settings(&mut self, learner: &str) -> Settings {
        let request = GetSettingsRequest {
            learner_id: learner.into(),
        };
        let response = self.client.get_settings(request).await.unwrap();
        response.into_inner().settings.unwrap()
    }

    async fn due_lemmas(&mut self, learner: &str) -> Vec<String> {
        let request = GetDueWordsRequest {
            learner_id: learner.into(),
            ..Default::default()
        };
        let words = self
            .client
            .get_due_words(request)
            .await
            .unwrap()
            .into_inner()
            .words;
        words.into_iter().map(|w| w.word.unwrap().lemma).collect()
    }

    /// Reviews a Word with Good and returns when it is next due.
    async fn review_good(&mut self, learner: &str, lemma: &str) -> DateTime<Utc> {
        let request = SubmitReviewRequest {
            learner_id: learner.into(),
            target_language: "fr".into(),
            lemma: lemma.into(),
            grade: Grade::Good as i32,
            request_id: format!("{learner}-{lemma}-{}", self.clock.now()),
        };
        let response = self.client.submit_review(request).await.unwrap();
        let at = response.into_inner().next_due_at.unwrap();
        DateTime::from_timestamp(at.seconds, at.nanos as u32).unwrap()
    }
}

fn limit(learner: &str, daily_new_word_limit: i32) -> UpdateSettingsRequest {
    UpdateSettingsRequest {
        learner_id: learner.into(),
        daily_new_word_limit: Some(daily_new_word_limit),
        ..Default::default()
    }
}

const FIVE_WORDS: [&str; 5] = ["un", "deux", "trois", "quatre", "cinq"];

#[sqlx::test]
async fn new_learner_has_default_pacing_settings(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    let defaults = Settings {
        encounter_threshold: 1,
        daily_new_word_limit: 20,
        timezone: "UTC".into(),
        target_retention: 0.9,
    };
    assert_eq!(app.settings("ada").await, defaults);
    app.encounter_all("ada", &["un"]).await;
    assert_eq!(app.settings("ada").await, defaults);
}

#[sqlx::test]
async fn pacing_settings_can_be_changed_and_unset_ones_are_kept(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    let changed = Settings {
        encounter_threshold: 1,
        daily_new_word_limit: 5,
        timezone: "Asia/Tokyo".into(),
        target_retention: 0.85,
    };
    let request = UpdateSettingsRequest {
        learner_id: "ada".into(),
        daily_new_word_limit: Some(5),
        timezone: Some("Asia/Tokyo".into()),
        target_retention: Some(0.85),
        ..Default::default()
    };
    assert_eq!(app.update(request).await, changed);
    assert_eq!(app.settings("ada").await, changed);

    let threshold_only = UpdateSettingsRequest {
        learner_id: "ada".into(),
        encounter_threshold: Some(2),
        ..Default::default()
    };
    let expected = Settings {
        encounter_threshold: 2,
        ..changed
    };
    assert_eq!(app.update(threshold_only).await, expected);
    assert_eq!(app.settings("ada").await, expected);
}

#[sqlx::test]
async fn due_words_offer_new_words_only_up_to_the_daily_limit(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.update(limit("ada", 2)).await;
    app.encounter_all("ada", &FIVE_WORDS).await;

    assert_eq!(app.due_lemmas("ada").await, ["un", "deux"]);
}

#[sqlx::test]
async fn first_reviews_use_up_the_limit_but_fetching_does_not(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.update(limit("ada", 2)).await;
    app.encounter_all("ada", &FIVE_WORDS).await;

    // Fetching repeatedly uses up nothing.
    for _ in 0..3 {
        assert_eq!(app.due_lemmas("ada").await, ["un", "deux"]);
    }

    app.review_good("ada", "un").await;
    assert_eq!(app.due_lemmas("ada").await, ["deux"]);
    // Only a Word's first Review counts, so reviewing it again later the same day does not.
    app.clock.advance(Duration::hours(10));
    app.review_good("ada", "un").await;
    assert_eq!(app.due_lemmas("ada").await, ["deux"]);

    app.review_good("ada", "deux").await;
    assert!(app.due_lemmas("ada").await.is_empty());
}

#[sqlx::test]
async fn raising_the_limit_offers_more_new_words_the_same_day(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.update(limit("ada", 1)).await;
    app.encounter_all("ada", &FIVE_WORDS).await;
    app.review_good("ada", "un").await;
    assert!(app.due_lemmas("ada").await.is_empty());

    app.update(limit("ada", 3)).await;
    assert_eq!(app.due_lemmas("ada").await, ["deux", "trois"]);

    app.update(limit("ada", 0)).await;
    assert!(app.due_lemmas("ada").await.is_empty());
}

#[sqlx::test]
async fn the_limit_resets_at_the_learners_local_midnight(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    // The clock starts at 12:00 UTC: 21:00 in Tokyo, whose midnight is at 15:00 UTC.
    let tokyo = UpdateSettingsRequest {
        timezone: Some("Asia/Tokyo".into()),
        ..limit("ada", 1)
    };
    app.update(tokyo).await;
    app.update(limit("bob", 1)).await; // stays in UTC
    for learner in ["ada", "bob"] {
        app.encounter_all(learner, &FIVE_WORDS).await;
        app.review_good(learner, "un").await;
        assert!(app.due_lemmas(learner).await.is_empty());
    }

    // 23:59 in Tokyo: still the same day.
    app.clock
        .advance(Duration::hours(2) + Duration::minutes(59));
    assert!(app.due_lemmas("ada").await.is_empty());

    // Midnight in Tokyo: a new day for ada, but bob's UTC day has 9 hours to go.
    app.clock.advance(Duration::minutes(1));
    assert_eq!(app.due_lemmas("ada").await, ["deux"]);
    assert!(app.due_lemmas("bob").await.is_empty());

    // Reviewing again a Word first reviewed yesterday uses up nothing of today's limit.
    app.review_good("ada", "un").await;
    assert_eq!(app.due_lemmas("ada").await, ["deux"]);

    // The first Review of the new day uses up ada's new limit.
    app.review_good("ada", "deux").await;
    assert!(app.due_lemmas("ada").await.is_empty());
}

#[sqlx::test]
async fn higher_target_retention_schedules_the_next_review_sooner(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    for (learner, target_retention) in [("ada", 0.95), ("bob", 0.8)] {
        let request = UpdateSettingsRequest {
            learner_id: learner.into(),
            target_retention: Some(target_retention),
            ..Default::default()
        };
        app.update(request).await;
        app.encounter_all(learner, &["pain"]).await;
    }
    let ada = app.review_good("ada", "pain").await;
    let bob = app.review_good("bob", "pain").await;
    assert!(
        ada < bob,
        "0.95 due {ada} should be sooner than 0.8 due {bob}"
    );

    // And on later Reviews too.
    app.clock.advance(bob - app.clock.now());
    let ada = app.review_good("ada", "pain").await;
    let bob = app.review_good("bob", "pain").await;
    assert!(
        ada < bob,
        "0.95 due {ada} should be sooner than 0.8 due {bob}"
    );
}

#[sqlx::test]
async fn invalid_pacing_settings_are_rejected(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    let before = app
        .update(UpdateSettingsRequest {
            timezone: Some("Europe/Paris".into()),
            target_retention: Some(0.8),
            ..limit("ada", 7)
        })
        .await;

    let invalid = [
        limit("ada", -1),
        limit("ada", i32::MIN),
        UpdateSettingsRequest {
            learner_id: "ada".into(),
            timezone: Some("Mars/Olympus_Mons".into()),
            ..Default::default()
        },
        UpdateSettingsRequest {
            learner_id: "ada".into(),
            timezone: Some(String::new()),
            ..Default::default()
        },
    ]
    .into_iter()
    .chain(
        [0.0, 1.0, -0.5, 1.5, f64::NAN, f64::INFINITY].map(|target_retention| {
            UpdateSettingsRequest {
                learner_id: "ada".into(),
                target_retention: Some(target_retention),
                ..Default::default()
            }
        }),
    );
    for request in invalid {
        let description = format!("{request:?}");
        let status = app.client.update_settings(request).await.unwrap_err();
        assert_eq!(status.code(), Code::InvalidArgument, "{description}");
    }
    assert_eq!(app.settings("ada").await, before);
}
