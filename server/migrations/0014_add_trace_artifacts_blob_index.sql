-- Trace-blob accounting and hourly dead-blob pruning probe artifacts by blob_id.
CREATE INDEX cursor_run_trace_artifacts_blob ON cursor_run_trace_artifacts(blob_id);
