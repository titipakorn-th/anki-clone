# Vocabulary Review

Collects the words a language learner meets while using other services, and schedules when each should be reviewed again so it sticks.

## Language

**Learner**:
A person learning a language, identified by an id that another service assigns.
_Avoid_: User, account, student

**Target language**:
A language a learner is learning; a learner may have several.
_Avoid_: Course, deck, foreign language

**Word**:
The unit a learner accumulates and reviews: one lemma in one target language for one learner, together with all its meanings.
_Avoid_: Card, note, item, term, vocab entry

**Lemma**:
The base dictionary form that identifies a word (e.g. "run" for "ran", "running"), supplied by the calling service.
_Avoid_: Headword, root, stem, key

**Surface form**:
The exact form of a word as it appeared in an encounter (e.g. "ran").
_Avoid_: Token, inflection, raw word

**Meaning**:
One translation or definition attached to a word; a word collects every meaning it is given.
_Avoid_: Sense, gloss, back, answer

**Encounter**:
One occasion where a learner meets a word outside a review, optionally with the sentence it appeared in.
_Avoid_: Sighting, exposure, hit

**Deliberate encounter**:
An encounter where the learner chose to save the word, rather than merely meeting it.
_Avoid_: Manual add, bookmark, save

**Source service**:
The calling service an encounter came from.
_Avoid_: Client, origin, app

**Review**:
A deliberate recall attempt by the learner, graded by how well they remembered.
_Avoid_: Study, practice, repetition, answer

**Grade**:
How well the learner recalled a word in a review: Again, Hard, Good or Easy.
_Avoid_: Score, rating, result, ease

### Word lifecycle

**Stage**:
Where a word is in its lifecycle: Tracked, Active or Known.
_Avoid_: Status, state, phase

**Tracked**:
A word that has been encountered fewer times than the learner's encounter threshold, and so is not yet reviewed.
_Avoid_: Pending, candidate, inbox

**Active**:
A word with a review schedule that comes up for review when due.
_Avoid_: Learning, scheduled, in deck

**Known**:
A word the learner has declared they know; it is no longer reviewed but still collects encounters, and can be reactivated.
_Avoid_: Suspended, buried, mastered, archived

**New word**:
An active word that has never been reviewed.
_Avoid_: Unseen, fresh, unlearned

### Learner settings

**Encounter threshold**:
How many encounters a word needs before it becomes active; a deliberate encounter skips it.
_Avoid_: Promotion count, min sightings

**Daily new-word limit**:
The most new words a learner is introduced to in one day of their own timezone.
_Avoid_: New cards per day, quota

**Target retention**:
The probability of recall at which a word should next come up for review.
_Avoid_: Desired retention, success rate
