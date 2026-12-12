CREATE TABLE learners (
    id                   TEXT PRIMARY KEY,
    encounter_threshold  INTEGER NOT NULL DEFAULT 1,
    daily_new_word_limit INTEGER NOT NULL DEFAULT 20,
    timezone             TEXT NOT NULL DEFAULT 'UTC',
    target_retention     DOUBLE PRECISION NOT NULL DEFAULT 0.9,
    created_at           TIMESTAMPTZ NOT NULL
);

CREATE TABLE words (
    id              BIGSERIAL PRIMARY KEY,
    learner_id      TEXT NOT NULL REFERENCES learners (id) ON DELETE CASCADE,
    target_language TEXT NOT NULL,
    lemma           TEXT NOT NULL, -- normalised: NFC + case folding (ADR 0001)
    stage           TEXT NOT NULL CHECK (stage IN ('tracked', 'active', 'known')),
    created_at      TIMESTAMPTZ NOT NULL,
    UNIQUE (learner_id, target_language, lemma)
);

CREATE TABLE meanings (
    id      BIGSERIAL PRIMARY KEY,
    word_id BIGINT NOT NULL REFERENCES words (id) ON DELETE CASCADE,
    meaning TEXT NOT NULL,
    UNIQUE (word_id, meaning)
);

CREATE TABLE encounters (
    id             BIGSERIAL PRIMARY KEY,
    learner_id     TEXT NOT NULL REFERENCES learners (id) ON DELETE CASCADE,
    word_id        BIGINT NOT NULL REFERENCES words (id) ON DELETE CASCADE,
    surface_form   TEXT NOT NULL,
    sentence       TEXT,
    source_service TEXT NOT NULL,
    request_id     TEXT,
    encountered_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX encounters_word_id ON encounters (word_id);
CREATE UNIQUE INDEX encounters_request_id ON encounters (learner_id, request_id) WHERE request_id IS NOT NULL;
