ALTER TABLE learners ADD CONSTRAINT encounter_threshold_at_least_1 CHECK (encounter_threshold >= 1);
ALTER TABLE encounters ADD COLUMN deliberate BOOLEAN NOT NULL DEFAULT false;
