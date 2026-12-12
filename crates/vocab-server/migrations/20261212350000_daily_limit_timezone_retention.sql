-- The columns themselves came with the initial schema; these match UpdateSettings' validation.
ALTER TABLE learners
    ADD CONSTRAINT daily_new_word_limit_not_negative CHECK (daily_new_word_limit >= 0),
    ADD CONSTRAINT target_retention_between_0_and_1 CHECK (target_retention > 0 AND target_retention < 1);
