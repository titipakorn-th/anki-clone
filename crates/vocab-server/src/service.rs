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
        .bind(Stage::on_first_encounter().as_str())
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

        let word_id = if inserted == 0 {
            // A repeated request id: undo everything and report the original Encounter's Word.
            tx.rollback().await.map_err(internal)?;
            let original: Option<(i64,)> = sqlx::query_as(
                "SELECT word_id FROM encounters WHERE learner_id = $1 AND request_id = $2",
            )
            .bind(&req.learner_id)
            .bind(&req.request_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
            match original {
                Some((original_word_id,)) => original_word_id,
                // The original Word was deleted between the two statements.
                None => return Ok(Response::new(RecordEncounterResponse { word: None })),
            }
        } else {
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
            word_id
        };

        let word = self.word(&req.learner_id, word_id).await?;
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

        let mut rows = self
            .list(WordQuery {
                learner_id: &req.learner_id,
                target_language: Some(req.target_language.as_str()).filter(|t| !t.is_empty()),
                stage,
                after_id,
                // One extra row tells us whether another page exists.
                limit: page_size + 1,
                ..Default::default()
            })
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

/// Which of a learner's Words to read, in id order.
#[derive(Default)]
struct WordQuery<'a> {
    learner_id: &'a str,
    target_language: Option<&'a str>,
    stage: Option<Stage>,
    word_id: Option<i64>,
    /// Keyset paging: only Words with a larger id.
    after_id: i64,
    limit: i64,
}

#[derive(sqlx::FromRow)]
struct WordRow {
    id: i64,
    target_language: String,
    lemma: String,
    stage: String,
    encounter_count: i64,
    meanings: Vec<String>,
}

impl VocabularyReviewService {
    async fn word(&self, learner_id: &str, word_id: i64) -> Result<Option<pb::Word>, Status> {
        let words = self
            .list(WordQuery {
                learner_id,
                word_id: Some(word_id),
                limit: 1,
                ..Default::default()
            })
            .await?;
        Ok(words.into_iter().next().map(|(_, word)| word))
    }

    /// Reads Words paired with their ids. Never writes.
    async fn list(&self, query: WordQuery<'_>) -> Result<Vec<(i64, pb::Word)>, Status> {
        let rows: Vec<WordRow> = sqlx::query_as(
            "SELECT w.id, w.target_language, w.lemma, w.stage,
                    (SELECT count(*) FROM encounters e WHERE e.word_id = w.id) AS encounter_count,
                    ARRAY(SELECT m.meaning FROM meanings m WHERE m.word_id = w.id ORDER BY m.id)
                        AS meanings
             FROM words w
             WHERE w.learner_id = $1
               AND ($2::text IS NULL OR w.target_language = $2)
               AND ($3::text IS NULL OR w.stage = $3)
               AND ($4::bigint IS NULL OR w.id = $4)
               AND w.id > $5
             ORDER BY w.id
             LIMIT $6",
        )
        .bind(query.learner_id)
        .bind(query.target_language)
        .bind(query.stage.map(Stage::as_str))
        .bind(query.word_id)
        .bind(query.after_id)
        .bind(query.limit)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;

        rows.into_iter()
            .map(|row| {
                let stage = Stage::parse(&row.stage)
                    .ok_or_else(|| internal(format!("unknown stage in database: {}", row.stage)))?;
                let word = pb::Word {
                    target_language: row.target_language,
                    lemma: row.lemma,
                    stage: stage_to_pb(stage) as i32,
                    encounter_count: u32::try_from(row.encounter_count).map_err(internal)?,
                    meanings: row.meanings,
                };
                Ok((row.id, word))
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

fn stage_to_pb(stage: Stage) -> pb::Stage {
    match stage {
        Stage::Tracked => pb::Stage::Tracked,
        Stage::Active => pb::Stage::Active,
        Stage::Known => pb::Stage::Known,
    }
}

/// `None` for STAGE_UNSPECIFIED.
fn stage_from_pb(stage: pb::Stage) -> Option<Stage> {
    Stage::ALL.into_iter().find(|s| stage_to_pb(*s) == stage)
}
