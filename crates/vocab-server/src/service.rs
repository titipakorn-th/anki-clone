use std::{collections::HashMap, sync::Arc};

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use tonic::{Request, Response, Status};
use vocab_core::{
    is_valid_daily_new_word_limit, is_valid_encounter_threshold, is_valid_target_retention,
    new_words_remaining, normalise_lemma,
    review::{self, Grade, Memory, MemoryState},
    Stage, DEFAULT_DAILY_NEW_WORD_LIMIT, DEFAULT_ENCOUNTER_THRESHOLD, DEFAULT_TARGET_RETENTION,
    DEFAULT_TIMEZONE,
};
use vocab_proto::v1::{
    self as pb, vocabulary_review_server::VocabularyReview, DeleteWordRequest, DeleteWordResponse,
    DueWord, EraseLearnerRequest, EraseLearnerResponse, GetDueWordsRequest, GetDueWordsResponse,
    GetSettingsRequest, GetSettingsResponse, ListWordsRequest, ListWordsResponse, MarkKnownRequest,
    MarkKnownResponse, ReactivateRequest, ReactivateResponse, RecordEncounterRequest,
    RecordEncounterResponse, SubmitReviewRequest, SubmitReviewResponse, UpdateSettingsRequest,
    UpdateSettingsResponse,
};

use crate::Clock;

const DEFAULT_PAGE_SIZE: i64 = 50;
const MAX_PAGE_SIZE: i64 = 500;
const RECENT_SENTENCES: i64 = 3;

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
        // Locked before the Word, as UpdateSettings does, so a concurrent threshold change
        // either sees this Encounter or is seen by it.
        let (threshold,): (i32,) =
            sqlx::query_as("SELECT encounter_threshold FROM learners WHERE id = $1 FOR SHARE")
                .bind(&req.learner_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(internal)?
                // EraseLearner removed the Learner after the insert above saw it.
                .ok_or_else(|| Status::aborted("the learner was erased concurrently, retry"))?;
        let (word_id,): (i64,) = sqlx::query_as(
            "INSERT INTO words (learner_id, target_language, lemma, stage, created_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (learner_id, target_language, lemma) DO UPDATE SET lemma = EXCLUDED.lemma
             RETURNING id",
        )
        .bind(&req.learner_id)
        .bind(&req.target_language)
        .bind(&lemma)
        .bind(Stage::Tracked.as_str())
        .bind(now)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        let inserted = sqlx::query(
            "INSERT INTO encounters
                 (learner_id, word_id, surface_form, sentence, source_service, request_id,
                  deliberate, encountered_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             ON CONFLICT (learner_id, request_id) WHERE request_id IS NOT NULL DO NOTHING",
        )
        .bind(&req.learner_id)
        .bind(word_id)
        .bind(&req.surface_form)
        .bind(&req.sentence)
        .bind(&req.source_service)
        // An empty request id means none, so callers sending "" are not deduplicated together.
        .bind(req.request_id.as_deref().filter(|id| !id.is_empty()))
        .bind(req.deliberate)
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
            let (stage, encounter_count): (String, i64) = sqlx::query_as(
                "SELECT stage, (SELECT count(*) FROM encounters WHERE word_id = $1)
                 FROM words WHERE id = $1",
            )
            .bind(word_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(internal)?;
            let stage = parse_stage(&stage)?;
            let next = stage.after_encounters(
                to_u32(encounter_count)?,
                to_u32(threshold.into())?,
                req.deliberate,
            );
            if next != stage {
                sqlx::query("UPDATE words SET stage = $2, activated_at = $3 WHERE id = $1")
                    .bind(word_id)
                    .bind(next.as_str())
                    .bind(now)
                    .execute(&mut *tx)
                    .await
                    .map_err(internal)?;
            }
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

    async fn get_settings(
        &self,
        request: Request<GetSettingsRequest>,
    ) -> Result<Response<GetSettingsResponse>, Status> {
        let req = request.into_inner();
        require("learner_id", &req.learner_id)?;
        let settings = self.settings(&self.pool, &req.learner_id).await?;
        Ok(Response::new(GetSettingsResponse {
            settings: Some(settings.to_pb()?),
        }))
    }

    async fn update_settings(
        &self,
        request: Request<UpdateSettingsRequest>,
    ) -> Result<Response<UpdateSettingsResponse>, Status> {
        let req = request.into_inner();
        require("learner_id", &req.learner_id)?;
        let new_threshold = req
            .encounter_threshold
            .map(|threshold| {
                if !is_valid_encounter_threshold(threshold) {
                    return Err(Status::invalid_argument(
                        "encounter_threshold must be at least 1",
                    ));
                }
                i32::try_from(threshold).map_err(|_| {
                    Status::invalid_argument(format!(
                        "encounter_threshold must be at most {}",
                        i32::MAX
                    ))
                })
            })
            .transpose()?;
        if let Some(limit) = req.daily_new_word_limit {
            if !is_valid_daily_new_word_limit(limit) {
                return Err(Status::invalid_argument(
                    "daily_new_word_limit must not be negative",
                ));
            }
        }
        if let Some(target_retention) = req.target_retention {
            if !is_valid_target_retention(target_retention) {
                return Err(Status::invalid_argument(
                    "target_retention must be strictly between 0 and 1",
                ));
            }
        }
        if let Some(timezone) = &req.timezone {
            // Postgres does the local-day arithmetic, so its timezone database is the authority.
            let (known,): (bool,) =
                sqlx::query_as("SELECT EXISTS (SELECT 1 FROM pg_timezone_names WHERE name = $1)")
                    .bind(timezone)
                    .fetch_one(&self.pool)
                    .await
                    .map_err(internal)?;
            if !known {
                return Err(Status::invalid_argument(format!(
                    "timezone {timezone:?} is not a known IANA timezone"
                )));
            }
        }
        let now = self.clock.now();

        let mut tx = self.pool.begin().await.map_err(internal)?;
        sqlx::query("INSERT INTO learners (id, created_at) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(&req.learner_id)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        // An unset setting keeps the stored one.
        let settings: LearnerSettings = sqlx::query_as(
            "UPDATE learners
             SET encounter_threshold = COALESCE($2, encounter_threshold),
                 daily_new_word_limit = COALESCE($3, daily_new_word_limit),
                 timezone = COALESCE($4, timezone),
                 target_retention = COALESCE($5, target_retention)
             WHERE id = $1
             RETURNING encounter_threshold, daily_new_word_limit, timezone, target_retention",
        )
        .bind(&req.learner_id)
        .bind(new_threshold)
        .bind(req.daily_new_word_limit)
        .bind(&req.timezone)
        .bind(req.target_retention)
        .fetch_one(&mut *tx)
        .await
        .map_err(internal)?;
        let threshold = to_u32(settings.encounter_threshold.into())?;

        // A lower threshold may now be reached by Tracked Words; a higher one moves nothing back.
        let tracked: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT w.id, (SELECT count(*) FROM encounters e WHERE e.word_id = w.id)
             FROM words w WHERE w.learner_id = $1 AND w.stage = $2
             FOR UPDATE",
        )
        .bind(&req.learner_id)
        .bind(Stage::Tracked.as_str())
        .fetch_all(&mut *tx)
        .await
        .map_err(internal)?;
        let mut activated = vec![];
        for (word_id, encounter_count) in tracked {
            // A deliberate encounter already made its Word Active, so only the count matters here.
            let next = Stage::Tracked.after_encounters(to_u32(encounter_count)?, threshold, false);
            if next == Stage::Active {
                activated.push(word_id);
            }
        }
        sqlx::query("UPDATE words SET stage = $2, activated_at = $3 WHERE id = ANY($1)")
            .bind(&activated)
            .bind(Stage::Active.as_str())
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(internal)?;
        tx.commit().await.map_err(internal)?;

        Ok(Response::new(UpdateSettingsResponse {
            settings: Some(settings.to_pb()?),
        }))
    }

    async fn get_due_words(
        &self,
        request: Request<GetDueWordsRequest>,
    ) -> Result<Response<GetDueWordsResponse>, Status> {
        let req = request.into_inner();
        require("learner_id", &req.learner_id)?;
        let max_count = match req.max_count {
            0 => DEFAULT_PAGE_SIZE,
            n => i64::from(n).min(MAX_PAGE_SIZE),
        };
        let target_language = Some(req.target_language.as_str()).filter(|t| !t.is_empty());
        let now = self.clock.now();

        let due_reviewed: Vec<MemoryRow> = sqlx::query_as(
            "SELECT id, stability, difficulty, stability_fast, last_reviewed_at
             FROM words
             WHERE learner_id = $1 AND ($2::text IS NULL OR target_language = $2)
               AND stage = $3 AND due_at <= $4
             ORDER BY id",
        )
        .bind(&req.learner_id)
        .bind(target_language)
        .bind(Stage::Active.as_str())
        .bind(now)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut by_recall: Vec<(f32, i64)> = due_reviewed
            .into_iter()
            .map(|row| (review::retrievability(row.memory(), now), row.id))
            .collect();
        by_recall.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut ids: Vec<i64> = by_recall.into_iter().map(|(_, id)| id).collect();
        ids.truncate(max_count as usize);

        let settings = self.settings(&self.pool, &req.learner_id).await?;
        // A New word counts against the limit on its first Review, in the learner's local day.
        let (first_reviewed_today,): (i64,) = sqlx::query_as(
            "WITH today AS (
                 SELECT date_trunc('day', $2 AT TIME ZONE $3) AT TIME ZONE $3 AS start
             )
             SELECT count(DISTINCT r.word_id) FROM reviews r, today
             WHERE r.learner_id = $1 AND r.reviewed_at >= today.start
               AND NOT EXISTS (
                   SELECT 1 FROM reviews earlier
                   WHERE earlier.word_id = r.word_id AND earlier.reviewed_at < today.start
               )",
        )
        .bind(&req.learner_id)
        .bind(now)
        .bind(&settings.timezone)
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let new_word_count = (max_count - ids.len() as i64).min(new_words_remaining(
            settings.daily_new_word_limit,
            first_reviewed_today,
        ));

        let new_words: Vec<(i64,)> = sqlx::query_as(
            "SELECT id FROM words
             WHERE learner_id = $1 AND ($2::text IS NULL OR target_language = $2)
               AND stage = $3 AND due_at IS NULL
             ORDER BY activated_at, id
             LIMIT $4",
        )
        .bind(&req.learner_id)
        .bind(target_language)
        .bind(Stage::Active.as_str())
        .bind(new_word_count)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        ids.extend(new_words.into_iter().map(|(id,)| id));

        let mut words: HashMap<i64, pb::Word> = self
            .list(WordQuery {
                learner_id: &req.learner_id,
                word_ids: Some(&ids),
                limit: ids.len() as i64,
                ..Default::default()
            })
            .await?
            .into_iter()
            .collect();
        let sentences: Vec<(i64, String)> = sqlx::query_as(
            "SELECT word_id, sentence FROM (
                 SELECT word_id, sentence,
                        row_number() OVER (PARTITION BY word_id ORDER BY id DESC) AS recency
                 FROM encounters
                 WHERE word_id = ANY($1) AND sentence IS NOT NULL
             ) recent
             WHERE recency <= $2
             ORDER BY word_id, recency",
        )
        .bind(&ids)
        .bind(RECENT_SENTENCES)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;

        let words = ids
            .iter()
            // A Word deleted between the queries drops out of the list.
            .filter_map(|id| {
                let word = words.remove(id)?;
                let recent_sentences = sentences
                    .iter()
                    .filter(|(word_id, _)| word_id == id)
                    .map(|(_, sentence)| sentence.clone())
                    .collect();
                Some(DueWord {
                    word: Some(word),
                    recent_sentences,
                })
            })
            .collect();
        Ok(Response::new(GetDueWordsResponse { words }))
    }

    async fn submit_review(
        &self,
        request: Request<SubmitReviewRequest>,
    ) -> Result<Response<SubmitReviewResponse>, Status> {
        let req = request.into_inner();
        require("learner_id", &req.learner_id)?;
        require("target_language", &req.target_language)?;
        require("lemma", &req.lemma)?;
        require("request_id", &req.request_id)?;
        let grade = match pb::Grade::try_from(req.grade) {
            Ok(pb::Grade::Again) => Grade::Again,
            Ok(pb::Grade::Hard) => Grade::Hard,
            Ok(pb::Grade::Good) => Grade::Good,
            Ok(pb::Grade::Easy) => Grade::Easy,
            Ok(pb::Grade::Unspecified) | Err(_) => {
                return Err(Status::invalid_argument("grade is not valid"))
            }
        };
        let now = self.clock.now();

        let mut tx = self.pool.begin().await.map_err(internal)?;
        // Locking the Word serialises Reviews of it, so each one builds on the last.
        let word: Option<WordMemoryRow> = sqlx::query_as(
            "SELECT id, stage, stability, difficulty, stability_fast, last_reviewed_at
             FROM words WHERE learner_id = $1 AND target_language = $2 AND lemma = $3
             FOR UPDATE",
        )
        .bind(&req.learner_id)
        .bind(&req.target_language)
        .bind(normalise_lemma(&req.lemma))
        .fetch_optional(&mut *tx)
        .await
        .map_err(internal)?;

        if let Some(due_at) = original_review(&mut *tx, &req).await? {
            return Ok(reviewed(due_at));
        }
        let Some(word) = word else {
            return Err(no_such_word());
        };
        if parse_stage(&word.stage)? != Stage::Active {
            return Err(Status::failed_precondition(format!(
                "only Active words can be reviewed; this word is {}",
                word.stage
            )));
        }

        let settings = self.settings(&mut *tx, &req.learner_id).await?;
        let next = review::schedule(word.memory(), grade, settings.target_retention as f32, now);
        let state = next.memory.state;
        let inserted = sqlx::query(
            "INSERT INTO reviews (learner_id, word_id, grade, request_id, reviewed_at,
                                  stability, difficulty, stability_fast, due_at)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
             ON CONFLICT (learner_id, request_id) DO NOTHING",
        )
        .bind(&req.learner_id)
        .bind(word.id)
        .bind(grade_name(grade))
        .bind(&req.request_id)
        .bind(now)
        .bind(state.stability)
        .bind(state.difficulty)
        .bind(state.stability_fast)
        .bind(next.due_at)
        .execute(&mut *tx)
        .await
        .map_err(internal)?
        .rows_affected();
        if inserted == 0 {
            // The same request id committed concurrently: report its result instead.
            tx.rollback().await.map_err(internal)?;
            let due_at = original_review(&self.pool, &req)
                .await?
                .ok_or_else(|| Status::aborted("conflicting review, retry"))?;
            return Ok(reviewed(due_at));
        }
        sqlx::query(
            "UPDATE words SET stability = $2, difficulty = $3, stability_fast = $4,
                              last_reviewed_at = $5, due_at = $6
             WHERE id = $1",
        )
        .bind(word.id)
        .bind(state.stability)
        .bind(state.difficulty)
        .bind(state.stability_fast)
        .bind(now)
        .bind(next.due_at)
        .execute(&mut *tx)
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)?;

        Ok(reviewed(next.due_at))
    }

    async fn erase_learner(
        &self,
        request: Request<EraseLearnerRequest>,
    ) -> Result<Response<EraseLearnerResponse>, Status> {
        let req = request.into_inner();
        require("learner_id", &req.learner_id)?;
        // Every table of learner data cascades from learners, directly or through words.
        sqlx::query("DELETE FROM learners WHERE id = $1")
            .bind(&req.learner_id)
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        Ok(Response::new(EraseLearnerResponse {}))
    }

    async fn mark_known(
        &self,
        request: Request<MarkKnownRequest>,
    ) -> Result<Response<MarkKnownResponse>, Status> {
        let req = request.into_inner();
        let lemma = word_lemma(&req.learner_id, &req.target_language, &req.lemma)?;
        // Only Active ↔ Known; the FSRS state stays on the Word, so Reactivate can restore it.
        let updated: Option<(i64,)> = sqlx::query_as(
            "UPDATE words SET stage = $4
             WHERE learner_id = $1 AND target_language = $2 AND lemma = $3
               AND stage IN ($4, $5)
             RETURNING id",
        )
        .bind(&req.learner_id)
        .bind(&req.target_language)
        .bind(&lemma)
        .bind(Stage::Known.as_str())
        .bind(Stage::Active.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let Some((word_id,)) = updated else {
            let stage = self
                .stage_of(&req.learner_id, &req.target_language, &lemma)
                .await?;
            return Err(Status::failed_precondition(format!(
                "only Active words can be marked Known; this word is {stage}"
            )));
        };
        let word = self.word(&req.learner_id, word_id).await?;
        Ok(Response::new(MarkKnownResponse { word }))
    }

    async fn reactivate(
        &self,
        request: Request<ReactivateRequest>,
    ) -> Result<Response<ReactivateResponse>, Status> {
        let req = request.into_inner();
        let lemma = word_lemma(&req.learner_id, &req.target_language, &req.lemma)?;
        let now = self.clock.now();
        // A reviewed Word keeps its FSRS memory and is due now; a Word never reviewed stays a
        // New word.
        let updated: Option<(i64,)> = sqlx::query_as(
            "UPDATE words SET stage = $4, due_at = CASE WHEN due_at IS NOT NULL THEN $6 END
             WHERE learner_id = $1 AND target_language = $2 AND lemma = $3 AND stage = $5
             RETURNING id",
        )
        .bind(&req.learner_id)
        .bind(&req.target_language)
        .bind(&lemma)
        .bind(Stage::Active.as_str())
        .bind(Stage::Known.as_str())
        .bind(now)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let Some((word_id,)) = updated else {
            let stage = self
                .stage_of(&req.learner_id, &req.target_language, &lemma)
                .await?;
            return Err(Status::failed_precondition(format!(
                "only Known words can be reactivated; this word is {stage}"
            )));
        };
        let word = self.word(&req.learner_id, word_id).await?;
        Ok(Response::new(ReactivateResponse { word }))
    }

    async fn delete_word(
        &self,
        request: Request<DeleteWordRequest>,
    ) -> Result<Response<DeleteWordResponse>, Status> {
        let req = request.into_inner();
        let lemma = word_lemma(&req.learner_id, &req.target_language, &req.lemma)?;
        // Meanings, Encounters and Reviews go with it (ON DELETE CASCADE).
        let deleted = sqlx::query(
            "DELETE FROM words WHERE learner_id = $1 AND target_language = $2 AND lemma = $3",
        )
        .bind(&req.learner_id)
        .bind(&req.target_language)
        .bind(&lemma)
        .execute(&self.pool)
        .await
        .map_err(internal)?
        .rows_affected();
        if deleted == 0 {
            return Err(no_such_word());
        }
        Ok(Response::new(DeleteWordResponse {}))
    }
}

/// A Learner's settings as stored.
#[derive(sqlx::FromRow)]
struct LearnerSettings {
    encounter_threshold: i32,
    daily_new_word_limit: i32,
    timezone: String,
    target_retention: f64,
}

impl LearnerSettings {
    fn to_pb(&self) -> Result<pb::Settings, Status> {
        Ok(pb::Settings {
            encounter_threshold: to_u32(self.encounter_threshold.into())?,
            daily_new_word_limit: self.daily_new_word_limit,
            timezone: self.timezone.clone(),
            target_retention: self.target_retention,
        })
    }
}

/// Which of a learner's Words to read, in id order.
#[derive(Default)]
struct WordQuery<'a> {
    learner_id: &'a str,
    target_language: Option<&'a str>,
    stage: Option<Stage>,
    word_ids: Option<&'a [i64]>,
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
    next_due_at: Option<DateTime<Utc>>,
}

/// A reviewed Word's FSRS memory as stored on the Word.
#[derive(sqlx::FromRow)]
struct MemoryRow {
    id: i64,
    stability: f32,
    difficulty: f32,
    stability_fast: f32,
    last_reviewed_at: DateTime<Utc>,
}

impl MemoryRow {
    fn memory(&self) -> Memory {
        Memory {
            state: MemoryState {
                stability: self.stability,
                difficulty: self.difficulty,
                stability_fast: self.stability_fast,
            },
            reviewed_at: self.last_reviewed_at,
        }
    }
}

#[derive(sqlx::FromRow)]
struct WordMemoryRow {
    id: i64,
    stage: String,
    stability: Option<f32>,
    difficulty: Option<f32>,
    stability_fast: Option<f32>,
    last_reviewed_at: Option<DateTime<Utc>>,
}

impl WordMemoryRow {
    /// `None` for a New word.
    fn memory(&self) -> Option<Memory> {
        Some(Memory {
            state: MemoryState {
                stability: self.stability?,
                difficulty: self.difficulty?,
                stability_fast: self.stability_fast?,
            },
            reviewed_at: self.last_reviewed_at?,
        })
    }
}

impl VocabularyReviewService {
    /// A Learner's settings; an unknown Learner has the defaults. Never writes.
    async fn settings(
        &self,
        executor: impl sqlx::PgExecutor<'_>,
        learner_id: &str,
    ) -> Result<LearnerSettings, Status> {
        let settings: Option<LearnerSettings> = sqlx::query_as(
            "SELECT encounter_threshold, daily_new_word_limit, timezone, target_retention
             FROM learners WHERE id = $1",
        )
        .bind(learner_id)
        .fetch_optional(executor)
        .await
        .map_err(internal)?;
        Ok(settings.unwrap_or_else(|| LearnerSettings {
            encounter_threshold: DEFAULT_ENCOUNTER_THRESHOLD as i32,
            daily_new_word_limit: DEFAULT_DAILY_NEW_WORD_LIMIT,
            timezone: DEFAULT_TIMEZONE.into(),
            target_retention: DEFAULT_TARGET_RETENTION,
        }))
    }

    async fn word(&self, learner_id: &str, word_id: i64) -> Result<Option<pb::Word>, Status> {
        let words = self
            .list(WordQuery {
                learner_id,
                word_ids: Some(&[word_id]),
                limit: 1,
                ..Default::default()
            })
            .await?;
        Ok(words.into_iter().next().map(|(_, word)| word))
    }

    /// The stored stage of a learner's Word, to explain why a stage change was refused.
    async fn stage_of(
        &self,
        learner_id: &str,
        target_language: &str,
        lemma: &str,
    ) -> Result<String, Status> {
        let stage: Option<(String,)> = sqlx::query_as(
            "SELECT stage FROM words
             WHERE learner_id = $1 AND target_language = $2 AND lemma = $3",
        )
        .bind(learner_id)
        .bind(target_language)
        .bind(lemma)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        stage.map(|(stage,)| stage).ok_or_else(no_such_word)
    }

    /// Reads Words paired with their ids. Never writes.
    async fn list(&self, query: WordQuery<'_>) -> Result<Vec<(i64, pb::Word)>, Status> {
        let rows: Vec<WordRow> = sqlx::query_as(
            "SELECT w.id, w.target_language, w.lemma, w.stage,
                    (SELECT count(*) FROM encounters e WHERE e.word_id = w.id) AS encounter_count,
                    ARRAY(SELECT m.meaning FROM meanings m WHERE m.word_id = w.id ORDER BY m.id)
                        AS meanings,
                    CASE WHEN w.stage = $7 THEN COALESCE(w.due_at, w.activated_at) END
                        AS next_due_at
             FROM words w
             WHERE w.learner_id = $1
               AND ($2::text IS NULL OR w.target_language = $2)
               AND ($3::text IS NULL OR w.stage = $3)
               AND ($4::bigint[] IS NULL OR w.id = ANY($4))
               AND w.id > $5
             ORDER BY w.id
             LIMIT $6",
        )
        .bind(query.learner_id)
        .bind(query.target_language)
        .bind(query.stage.map(Stage::as_str))
        .bind(query.word_ids)
        .bind(query.after_id)
        .bind(query.limit)
        .bind(Stage::Active.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;

        rows.into_iter()
            .map(|row| {
                let stage = parse_stage(&row.stage)?;
                let word = pb::Word {
                    target_language: row.target_language,
                    lemma: row.lemma,
                    stage: stage_to_pb(stage) as i32,
                    encounter_count: to_u32(row.encounter_count)?,
                    meanings: row.meanings,
                    next_due_at: row.next_due_at.map(timestamp),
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

/// Validates the fields that name one of a learner's Words and returns its normalised lemma.
fn word_lemma(learner_id: &str, target_language: &str, lemma: &str) -> Result<String, Status> {
    require("learner_id", learner_id)?;
    require("target_language", target_language)?;
    require("lemma", lemma)?;
    Ok(normalise_lemma(lemma))
}

fn no_such_word() -> Status {
    Status::not_found("the learner has no such word")
}

/// Logs the cause and hides it from the caller, so database details never cross the wire.
fn internal(err: impl std::fmt::Display) -> Status {
    tracing::error!(error = %err, "internal error");
    Status::internal("internal error")
}

fn parse_stage(stage: &str) -> Result<Stage, Status> {
    Stage::parse(stage).ok_or_else(|| internal(format!("unknown stage in database: {stage}")))
}

fn to_u32(n: i64) -> Result<u32, Status> {
    u32::try_from(n).map_err(internal)
}

/// The next due date of the Review already submitted with this request id, if any.
async fn original_review(
    executor: impl sqlx::PgExecutor<'_>,
    req: &SubmitReviewRequest,
) -> Result<Option<DateTime<Utc>>, Status> {
    let row: Option<(DateTime<Utc>,)> =
        sqlx::query_as("SELECT due_at FROM reviews WHERE learner_id = $1 AND request_id = $2")
            .bind(&req.learner_id)
            .bind(&req.request_id)
            .fetch_optional(executor)
            .await
            .map_err(internal)?;
    Ok(row.map(|(due_at,)| due_at))
}

fn reviewed(next_due_at: DateTime<Utc>) -> Response<SubmitReviewResponse> {
    Response::new(SubmitReviewResponse {
        next_due_at: Some(timestamp(next_due_at)),
    })
}

fn timestamp(at: DateTime<Utc>) -> prost_types::Timestamp {
    prost_types::Timestamp {
        seconds: at.timestamp(),
        nanos: at.timestamp_subsec_nanos() as i32,
    }
}

fn grade_name(grade: Grade) -> &'static str {
    match grade {
        Grade::Again => "again",
        Grade::Hard => "hard",
        Grade::Good => "good",
        Grade::Easy => "easy",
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
    Stage::ALL.into_iter().find(|s| stage_to_pb(*s) == stage)
}
