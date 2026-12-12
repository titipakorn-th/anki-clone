ALTER TABLE words
    ADD COLUMN activated_at     TIMESTAMPTZ, -- when the Word became Active; New words queue in this order
    -- FSRS memory after the last Review; all NULL for a New word.
    ADD COLUMN stability        REAL,
    ADD COLUMN difficulty       REAL,
    ADD COLUMN stability_fast   REAL,
    ADD COLUMN last_reviewed_at TIMESTAMPTZ,
    ADD COLUMN due_at           TIMESTAMPTZ; -- NULL for a New word, which is due from activated_at

UPDATE words SET activated_at = created_at WHERE stage = 'active';

CREATE TABLE reviews (
    id          BIGSERIAL PRIMARY KEY,
    learner_id  TEXT NOT NULL REFERENCES learners (id) ON DELETE CASCADE,
    word_id     BIGINT NOT NULL REFERENCES words (id) ON DELETE CASCADE,
    grade       TEXT NOT NULL CHECK (grade IN ('again', 'hard', 'good', 'easy')),
    request_id  TEXT NOT NULL,
    reviewed_at TIMESTAMPTZ NOT NULL,
    -- The FSRS state this Review produced.
    stability      REAL NOT NULL,
    difficulty     REAL NOT NULL,
    stability_fast REAL NOT NULL,
    due_at         TIMESTAMPTZ NOT NULL,
    UNIQUE (learner_id, request_id)
);

CREATE INDEX reviews_word_id ON reviews (word_id);
