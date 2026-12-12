use std::sync::Arc;

use sqlx::PgPool;
use tonic::{Request, Response, Status};
use vocab_core::{normalise_lemma, Stage};
use vocab_proto::v1::{
    self as pb, vocabulary_review_server::VocabularyReview, ListWordsRequest, ListWordsResponse,
    RecordEncounterRequest, RecordEncounterResponse,
};

use crate::Clock;

const DEFAULT_PAGE_SIZE: i64 = 50;
const MAX_PAGE_SIZE: i64 = 500;

pub struct VocabularyReviewService {
    pool: PgPool,
    clock: Arc<dyn Clock>,
}

impl VocabularyReviewService {
    pub fn new(pool: PgPool, clock: Arc<dyn Clock>) -> Self {
        Self { pool, clock }
    }
}

#[tonic::async_trait]
impl VocabularyReview for VocabularyReviewService {
    async fn record_encounter(
        &self,
        request: Request<RecordEncounterRequest>,
    ) -> Result<Response<RecordEncounterResponse>, Status> {
        let req = request.into_inner();
        require("learner_id", &req.learner_id)?;
        require("target_language", &req.target_language)?;
        require("lemma", &req.lemma)?;
        require("source_service", &req.source_service)?;
        if req.meanings.iter().any(|m| m.trim().is_empty()) {
            return Err(Status::invalid_argument("meanings must not be empty"));
        }
        let lemma = normalise_lemma(&req.lemma);
        let now = self.clock.now();

        let mut tx = self.pool.begin().await.map_err(internal)?;
        sqlx::query("INSERT INTO learners (id, created_at) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(&req.learner_id)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        let (word_id,): (i64,) = sqlx::query_as(
            "INSERT INTO words (learner_id, target_language, lemma, stage, created_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (learner_id, target_language, lemma) DO UPDATE SET lemma = EXCLUDED.lemma
             RETURNING id",
        )
        .bind(&req.learner_id)
        .bind(&req.target_language)
        .bind(&lemma)
        .bind(stage_to_db(Stage::on_first_encounter()))
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        let inserted = sqlx::query(
            "INSERT INTO encounters
                 (learner_id, word_id, surface_form, sentence, source_service, request_id, encountered_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7)
             ON CONFLICT (learner_id, request_id) WHERE request_id IS NOT NULL DO NOTHING",
        )
        .bind(&req.learner_id)
        .bind(word_id)
        .bind(&req.surface_form)
        .bind(&req.sentence)
        .bind(&req.source_service)
        // An empty request id means none, so callers sending "" are not deduplicated together.
        .bind(req.request_id.as_deref().filter(|id| !id.is_empty()))
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(internal)?
        .rows_affected();

        if inserted == 0 {
            // A repeated request id: undo everything and report the Word as it stands.
            tx.rollback().await.map_err(internal)?;
            let word = self
                .word(&req.learner_id, &req.target_language, &lemma)
                .await?;
            return Ok(Response::new(RecordEncounterResponse { word }));
        }

        sqlx::query(
            "INSERT INTO meanings (word_id, meaning) SELECT $1, unnest($2::text[])
             ON CONFLICT DO NOTHING",
        )
        .bind(word_id)
        .bind(&req.meanings)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)?;

        let word = self
            .word(&req.learner_id, &req.target_language, &lemma)
            .await?;
        Ok(Response::new(RecordEncounterResponse { word }))
    }

    async fn list_words(
        &self,
        request: Request<ListWordsRequest>,
    ) -> Result<Response<ListWordsResponse>, Status> {
        let req = request.into_inner();
        require("learner_id", &req.learner_id)?;
        let after_id = match req.page_token.as_str() {
            "" => 0,
            token => token
                .parse::<i64>()
                .map_err(|_| Status::invalid_argument("page_token is not valid"))?,
        };
        let page_size = match req.page_size {
            0 => DEFAULT_PAGE_SIZE,
            n => i64::from(n).min(MAX_PAGE_SIZE),
        };
        let stage = pb::Stage::try_from(req.stage)
            .map(stage_from_pb)
            .map_err(|_| Status::invalid_argument("stage is not valid"))?;
        let target_language = Some(req.target_language.as_str()).filter(|t| !t.is_empty());

        // One extra row tells us whether another page exists.
        let mut rows = self
            .list(
                &req.learner_id,
                target_language,
                stage,
                None,
                after_id,
                page_size + 1,
            )
            .await?;
        let next_page_token = if rows.len() as i64 > page_size {
            rows.truncate(page_size as usize);
            rows.last().map(|w| w.0.to_string()).unwrap_or_default()
        } else {
            String::new()
        };
        let words = rows.into_iter().map(|(_, word)| word).collect();
        Ok(Response::new(ListWordsResponse {
            words,
            next_page_token,
        }))
    }
}

type Row = (i64, String, String, String, i64, Vec<String>);

impl VocabularyReviewService {
    async fn word(
        &self,
        learner_id: &str,
        target_language: &str,
        lemma: &str,
    ) -> Result<Option<pb::Word>, Status> {
        let word = self
            .list(learner_id, Some(target_language), None, Some(lemma), 0, 1)
            .await?;
        Ok(word.into_iter().next().map(|(_, word)| word))
    }

    /// Reads a learner's Words in id order, paired with their ids. Never writes.
    async fn list(
        &self,
        learner_id: &str,
        target_language: Option<&str>,
        stage: Option<Stage>,
        lemma: Option<&str>,
        after_id: i64,
        limit: i64,
    ) -> Result<Vec<(i64, pb::Word)>, Status> {
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT w.id, w.target_language, w.lemma, w.stage,
                    (SELECT count(*) FROM encounters e WHERE e.word_id = w.id),
                    ARRAY(SELECT m.meaning FROM meanings m WHERE m.word_id = w.id ORDER BY m.id)
             FROM words w
             WHERE w.learner_id = $1
               AND ($2::text IS NULL OR w.target_language = $2)
               AND ($3::text IS NULL OR w.stage = $3)
               AND ($4::text IS NULL OR w.lemma = $4)
               AND w.id > $5
             ORDER BY w.id
             LIMIT $6",
        )
        .bind(learner_id)
        .bind(target_language)
        .bind(stage.map(stage_to_db))
        .bind(lemma)
        .bind(after_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;

        rows.into_iter()
            .map(|(id, target_language, lemma, stage, count, meanings)| {
                let word = pb::Word {
                    target_language,
                    lemma,
                    stage: stage_to_pb(stage_from_db(&stage)?) as i32,
                    encounter_count: u32::try_from(count).map_err(internal)?,
                    meanings,
                };
                Ok((id, word))
            })
            .collect()
    }
}

fn require(field: &str, value: &str) -> Result<(), Status> {
    if value.trim().is_empty() {
        return Err(Status::invalid_argument(format!(
            "{field} must not be empty"
        )));
    }
    Ok(())
}

fn internal(err: impl std::fmt::Display) -> Status {
    Status::internal(err.to_string())
}

fn stage_to_db(stage: Stage) -> &'static str {
    match stage {
        Stage::Tracked => "tracked",
        Stage::Active => "active",
        Stage::Known => "known",
    }
}

fn stage_from_db(stage: &str) -> Result<Stage, Status> {
    match stage {
        "tracked" => Ok(Stage::Tracked),
        "active" => Ok(Stage::Active),
        "known" => Ok(Stage::Known),
        other => Err(internal(format!("unknown stage in database: {other}"))),
    }
}

fn stage_to_pb(stage: Stage) -> pb::Stage {
    match stage {
        Stage::Tracked => pb::Stage::Tracked,
        Stage::Active => pb::Stage::Active,
        Stage::Known => pb::Stage::Known,
    }
}

/// `None` for STAGE_UNSPECIFIED.
fn stage_from_pb(stage: pb::Stage) -> Option<Stage> {
    match stage {
        pb::Stage::Unspecified => None,
        pb::Stage::Tracked => Some(Stage::Tracked),
        pb::Stage::Active => Some(Stage::Active),
        pb::Stage::Known => Some(Stage::Known),
    }
}
