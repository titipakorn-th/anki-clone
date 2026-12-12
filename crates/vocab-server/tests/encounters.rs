mod common;

use common::{encounter, TestApp};
use sqlx::PgPool;
use tonic::Code;
use vocab_proto::v1::{ListWordsRequest, RecordEncounterRequest, Stage, Word};

fn list(learner: &str) -> ListWordsRequest {
    ListWordsRequest {
        learner_id: learner.into(),
        ..Default::default()
    }
}

async fn words(app: &mut TestApp, request: ListWordsRequest) -> Vec<Word> {
    app.client
        .list_words(request)
        .await
        .unwrap()
        .into_inner()
        .words
}

fn lemmas(words: &[Word]) -> Vec<&str> {
    words.iter().map(|w| w.lemma.as_str()).collect()
}

#[sqlx::test]
async fn surface_forms_of_one_lemma_land_on_one_word(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    for (surface, lemma) in [("ran", "run"), ("running", "run"), ("Run", "run")] {
        let request = RecordEncounterRequest {
            surface_form: surface.into(),
            sentence: Some(format!("I {surface} home.")),
            ..encounter("ada", lemma)
        };
        app.client.record_encounter(request).await.unwrap();
    }

    let words = words(&mut app, list("ada")).await;
    assert_eq!(lemmas(&words), ["run"]);
    assert_eq!(words[0].encounter_count, 3);
    assert_eq!(words[0].stage(), Stage::Active);
}

#[sqlx::test]
async fn lemma_matching_ignores_case_and_unicode_form(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    for lemma in ["Caf\u{e9}", "Cafe\u{301}", "café"] {
        app.client
            .record_encounter(encounter("ada", lemma))
            .await
            .unwrap();
    }

    let words = words(&mut app, list("ada")).await;
    assert_eq!(lemmas(&words), ["caf\u{e9}"]);
    assert_eq!(words[0].encounter_count, 3);
}

#[sqlx::test]
async fn same_lemma_in_two_target_languages_is_two_words(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.client
        .record_encounter(encounter("ada", "pain"))
        .await
        .unwrap();
    let english = RecordEncounterRequest {
        target_language: "en".into(),
        ..encounter("ada", "pain")
    };
    app.client.record_encounter(english).await.unwrap();

    let words = words(&mut app, list("ada")).await;
    let mut languages: Vec<_> = words.iter().map(|w| w.target_language.as_str()).collect();
    languages.sort();
    assert_eq!(languages, ["en", "fr"]);
    assert!(words
        .iter()
        .all(|w| w.lemma == "pain" && w.encounter_count == 1));
}

#[sqlx::test]
async fn meanings_from_all_source_services_are_kept_once(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    let from_reader = RecordEncounterRequest {
        meanings: vec!["bread".into(), "loaf".into()],
        ..encounter("ada", "pain")
    };
    let from_chat = RecordEncounterRequest {
        source_service: "chat".into(),
        meanings: vec!["bread".into(), "pain".into()],
        ..encounter("ada", "pain")
    };
    app.client.record_encounter(from_reader).await.unwrap();
    let response = app
        .client
        .record_encounter(from_chat)
        .await
        .unwrap()
        .into_inner();

    assert_eq!(response.word.unwrap().meanings, ["bread", "loaf", "pain"]);
    assert_eq!(
        words(&mut app, list("ada")).await[0].meanings,
        ["bread", "loaf", "pain"]
    );
}

#[sqlx::test]
async fn repeated_request_id_is_counted_once(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    let request = RecordEncounterRequest {
        request_id: Some("req-1".into()),
        meanings: vec!["to run".into()],
        ..encounter("ada", "run")
    };
    app.client.record_encounter(request.clone()).await.unwrap();
    let retry = RecordEncounterRequest {
        meanings: vec!["to flee".into()],
        ..request
    };
    let response = app
        .client
        .record_encounter(retry)
        .await
        .unwrap()
        .into_inner();

    let word = response.word.unwrap();
    assert_eq!(word.encounter_count, 1);
    assert_eq!(word.meanings, ["to run"]);
    assert_eq!(words(&mut app, list("ada")).await[0].encounter_count, 1);

    // A retry is matched by request id alone, so it reports the original Word.
    let other_lemma = RecordEncounterRequest {
        request_id: Some("req-1".into()),
        ..encounter("ada", "walk")
    };
    let response = app
        .client
        .record_encounter(other_lemma)
        .await
        .unwrap()
        .into_inner();
    assert_eq!(response.word.unwrap().lemma, "run");
    assert_eq!(lemmas(&words(&mut app, list("ada")).await), ["run"]);

    let other = RecordEncounterRequest {
        request_id: Some("req-2".into()),
        ..encounter("ada", "run")
    };
    app.client.record_encounter(other).await.unwrap();
    assert_eq!(words(&mut app, list("ada")).await[0].encounter_count, 2);
}

#[sqlx::test]
async fn empty_request_id_counts_as_none(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    for _ in 0..2 {
        let request = RecordEncounterRequest {
            request_id: Some("".into()),
            ..encounter("ada", "run")
        };
        app.client.record_encounter(request).await.unwrap();
    }
    assert_eq!(words(&mut app, list("ada")).await[0].encounter_count, 2);
}

#[sqlx::test]
async fn list_words_pages_through_every_word(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    for lemma in ["a", "b", "c", "d", "e"] {
        app.client
            .record_encounter(encounter("ada", lemma))
            .await
            .unwrap();
    }

    let mut seen = vec![];
    let mut page_token = String::new();
    loop {
        let request = ListWordsRequest {
            page_size: 2,
            page_token,
            ..list("ada")
        };
        let page = app.client.list_words(request).await.unwrap().into_inner();
        assert!(page.words.len() <= 2);
        seen.extend(page.words.into_iter().map(|w| w.lemma));
        if page.next_page_token.is_empty() {
            break;
        }
        page_token = page.next_page_token;
    }
    assert_eq!(seen, ["a", "b", "c", "d", "e"]);
}

#[sqlx::test]
async fn list_words_filters_by_target_language_and_stage(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    app.client
        .record_encounter(encounter("ada", "pain"))
        .await
        .unwrap();
    let english = RecordEncounterRequest {
        target_language: "en".into(),
        ..encounter("ada", "bread")
    };
    app.client.record_encounter(english).await.unwrap();

    let french = ListWordsRequest {
        target_language: "fr".into(),
        ..list("ada")
    };
    assert_eq!(lemmas(&words(&mut app, french).await), ["pain"]);

    let active = ListWordsRequest {
        stage: Stage::Active as i32,
        ..list("ada")
    };
    assert_eq!(lemmas(&words(&mut app, active).await), ["pain", "bread"]);

    let tracked = ListWordsRequest {
        stage: Stage::Tracked as i32,
        ..list("ada")
    };
    assert!(words(&mut app, tracked).await.is_empty());
}

#[sqlx::test]
async fn list_words_for_unknown_learner_is_empty_and_creates_nothing(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    let first = app
        .client
        .list_words(list("nobody"))
        .await
        .unwrap()
        .into_inner();
    assert!(first.words.is_empty());
    assert!(first.next_page_token.is_empty());

    // Through the API, "created nothing" means the learner still reads as brand new.
    app.client
        .record_encounter(encounter("nobody", "run"))
        .await
        .unwrap();
    let words = words(&mut app, list("nobody")).await;
    assert_eq!(lemmas(&words), ["run"]);
    assert_eq!(words[0].encounter_count, 1);
}

#[sqlx::test]
async fn empty_required_fields_are_rejected(pool: PgPool) {
    let mut app = TestApp::start(pool).await;
    let invalid = [
        RecordEncounterRequest {
            lemma: "".into(),
            ..encounter("ada", "run")
        },
        RecordEncounterRequest {
            lemma: "  ".into(),
            ..encounter("ada", "run")
        },
        RecordEncounterRequest {
            target_language: "".into(),
            ..encounter("ada", "run")
        },
        RecordEncounterRequest {
            source_service: "".into(),
            ..encounter("ada", "run")
        },
        encounter("", "run"),
    ];
    for request in invalid {
        let status = app
            .client
            .record_encounter(request.clone())
            .await
            .unwrap_err();
        assert_eq!(status.code(), Code::InvalidArgument, "{request:?}");
    }
    let status = app.client.list_words(list("")).await.unwrap_err();
    assert_eq!(status.code(), Code::InvalidArgument);

    assert!(words(&mut app, list("ada")).await.is_empty());
}
