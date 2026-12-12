# The caller supplies the lemma, and one Word covers all its meanings

A Word is identified by (learner, target language, normalised lemma), where the calling service supplies the lemma and the service only normalises case and Unicode. Every meaning sent for that lemma attaches to the same Word and shares one review schedule. We rejected in-service lemmatisation (it needs language-specific NLP for every language) and one Word per meaning (callers mostly cannot tell which meaning was meant).

## Consequences

- Two callers that lemmatise differently will split one word into two Words; lemma quality is the caller's job.
- Homographs share a schedule: recalling "bank" (river) counts for "bank" (money).
- Moving to one Word per meaning later means migrating stored Words and their review histories.
