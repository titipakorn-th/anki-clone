-- GetDueWords counts today's first Reviews: today's Reviews by learner, then any earlier one per Word.
CREATE INDEX reviews_learner_id_reviewed_at ON reviews (learner_id, reviewed_at);
DROP INDEX reviews_word_id;
CREATE INDEX reviews_word_id_reviewed_at ON reviews (word_id, reviewed_at);
