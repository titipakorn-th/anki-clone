mod common;

use common::{encounter, TestApp};
use sqlx::PgPool;
use tonic::Code;
use vocab_proto::v1::{
    GetSettingsRequest, ListWordsRequest, RecordEncounterRequest, Settings, Stage,
    UpdateSettingsRequest,
};

async fn settings(app: &mut TestApp, learner: &str) -> Settings {
    let request = GetSettingsRequest {
        learner_id: learner.into(),
    };
    let response = app.client.get_settings(request).await.unwrap().into_inner();
    response.settings.unwrap()
}

async fn set_threshold(app: &mut TestApp, learner: &str, threshold: u32) -> Settings {
    let request = UpdateSettingsRequest {
        learner_id: learner.into(),
        encounter_threshold: Some(threshold),
        ..Default::default()
    };
    let response = app
        .client
        .update_settings(request)
        .await
        .unwrap()
        .into_inner();
    response.settings.unwrap()
}

/// Records one encounter and returns the stage of the Word it landed on.
async fn encounter_stage(app: &mut TestApp, request: RecordEncounterRequest) -> Stage {
    let response = app
        .client
        .record_encounter(request)
        .await
        .unwrap()
        .into_inner();
    response.word.unwrap().stage()
}

/// The stage of each of the learner's Words, by lemma.
async fn stages(app: &mut TestApp, learner: &str) -> Vec<(String, Stage)> {
    let request = ListWordsRequest {
        learner_id: learner.into(),
        ..Default::default()
    };
    let words = app
        .client
        .list_words(request)
        .await
        .unwrap()
        .into_inner()
        .words;
    words
        .into_iter()
        .map(|w| (w.lemma.clone(), w.stage()))
        .collect()
}

async fn encounter_times(app: &mut TestApp, learner: &str, lemma: &str, times: usize) {
    for _ in 0..times {
        app.client
            .record_encounter(encounter(learner, lemma))
            .await
            .unwrap();
    }
}

#[sqlx::test]
async fn new_learner_has_default_settings(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    assert_eq!(settings(&mut app, "ada").await.encounter_threshold, 1);

    // The default threshold of 1 makes a Word Active on its first encounter.
    assert_eq!(
        encounter_stage(&mut app, encounter("ada", "run")).await,
        Stage::Active
    );
    assert_eq!(settings(&mut app, "ada").await.encounter_threshold, 1);
}

#[sqlx::test]
async fn word_stays_tracked_until_encounters_reach_threshold(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    assert_eq!(
        set_threshold(&mut app, "ada", 3).await.encounter_threshold,
        3
    );
    assert_eq!(settings(&mut app, "ada").await.encounter_threshold, 3);

    for _ in 0..2 {
        assert_eq!(
            encounter_stage(&mut app, encounter("ada", "run")).await,
            Stage::Tracked
        );
    }
    assert_eq!(
        encounter_stage(&mut app, encounter("ada", "run")).await,
        Stage::Active
    );
    assert_eq!(
        stages(&mut app, "ada").await,
        [("run".into(), Stage::Active)]
    );
}

#[sqlx::test]
async fn deliberate_encounter_makes_word_active_whatever_the_threshold(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    set_threshold(&mut app, "ada", 3).await;

    let deliberate = RecordEncounterRequest {
        deliberate: true,
        ..encounter("ada", "run")
    };
    assert_eq!(encounter_stage(&mut app, deliberate).await, Stage::Active);

    // A deliberate encounter on an already Tracked Word promotes it too.
    encounter_times(&mut app, "ada", "walk", 1).await;
    let deliberate = RecordEncounterRequest {
        deliberate: true,
        ..encounter("ada", "walk")
    };
    assert_eq!(encounter_stage(&mut app, deliberate).await, Stage::Active);
}

#[sqlx::test]
async fn lowering_threshold_activates_tracked_words_that_qualify(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    set_threshold(&mut app, "ada", 5).await;
    encounter_times(&mut app, "ada", "one", 1).await;
    encounter_times(&mut app, "ada", "two", 2).await;
    encounter_times(&mut app, "ada", "three", 3).await;
    // Another learner's Words are not touched by ada's settings.
    set_threshold(&mut app, "bob", 5).await;
    encounter_times(&mut app, "bob", "two", 2).await;

    set_threshold(&mut app, "ada", 2).await;

    assert_eq!(
        stages(&mut app, "ada").await,
        [
            ("one".into(), Stage::Tracked),
            ("two".into(), Stage::Active),
            ("three".into(), Stage::Active),
        ]
    );
    assert_eq!(
        stages(&mut app, "bob").await,
        [("two".into(), Stage::Tracked)]
    );
}

#[sqlx::test]
async fn raising_threshold_leaves_active_words_active(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    encounter_times(&mut app, "ada", "run", 1).await;

    set_threshold(&mut app, "ada", 5).await;

    assert_eq!(
        stages(&mut app, "ada").await,
        [("run".into(), Stage::Active)]
    );
    // Further encounters do not move it back either.
    assert_eq!(
        encounter_stage(&mut app, encounter("ada", "run")).await,
        Stage::Active
    );
    // A new Word now needs 5 encounters.
    assert_eq!(
        encounter_stage(&mut app, encounter("ada", "walk")).await,
        Stage::Tracked
    );
}

#[sqlx::test]
async fn update_without_threshold_keeps_it(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    set_threshold(&mut app, "ada", 4).await;
    let request = UpdateSettingsRequest {
        learner_id: "ada".into(),
        encounter_threshold: None,
        ..Default::default()
    };
    let response = app
        .client
        .update_settings(request)
        .await
        .unwrap()
        .into_inner();
    assert_eq!(response.settings.unwrap().encounter_threshold, 4);
    assert_eq!(settings(&mut app, "ada").await.encounter_threshold, 4);
}

#[sqlx::test]
async fn invalid_settings_requests_are_rejected(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    set_threshold(&mut app, "ada", 3).await;

    for threshold in [0, i32::MAX as u32 + 1, u32::MAX] {
        let request = UpdateSettingsRequest {
            learner_id: "ada".into(),
            encounter_threshold: Some(threshold),
            ..Default::default()
        };
        let status = app.client.update_settings(request).await.unwrap_err();
        assert_eq!(status.code(), Code::InvalidArgument, "{threshold}");
    }
    assert_eq!(settings(&mut app, "ada").await.encounter_threshold, 3);
    let largest = i32::MAX as u32;
    assert_eq!(
        set_threshold(&mut app, "ada", largest)
            .await
            .encounter_threshold,
        largest
    );

    let status = app
        .client
        .update_settings(UpdateSettingsRequest::default())
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
    let status = app
        .client
        .get_settings(GetSettingsRequest::default())
        .await
        .unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);
}
