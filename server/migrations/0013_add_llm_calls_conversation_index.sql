-- A reverse traversal also orders equal timestamps by their implicit rowid descending.
CREATE INDEX llm_calls_conversation_created ON llm_calls(conversation_id, created_at_ms);
