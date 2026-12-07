-- An exported period is locked. HR cannot reopen it; an admin can, with a reason, and the export
-- batches that overlap the reopened period are then marked as superseded. This table is that mark:
-- append-only, at most one row per batch. The reason is free text and therefore encrypted
-- (`Encrypted<String>`, associated data `export_batch_supersession || reason || id`).

CREATE TABLE export_batch_supersession (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    batch_id      uuid NOT NULL UNIQUE REFERENCES export_batch (id),
    superseded_at timestamptz NOT NULL DEFAULT now(),
    superseded_by uuid NOT NULL REFERENCES person (id),
    reason_enc    bytea NOT NULL
);

CREATE FUNCTION export_batch_supersession_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'export_batch_supersession is append-only (% not allowed)', TG_OP;
END;
$$;

CREATE TRIGGER export_batch_supersession_append_only
    BEFORE UPDATE OR DELETE ON export_batch_supersession
    FOR EACH ROW EXECUTE FUNCTION export_batch_supersession_append_only();

CREATE TRIGGER export_batch_supersession_no_truncate
    BEFORE TRUNCATE ON export_batch_supersession
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_truncate();
