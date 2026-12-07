-- Impersonation: an admin looks along as an employee or manager to help them (view-only; the
-- server refuses every state-changing call meanwhile). One row per session of looking along.
-- The reason is free text, so encrypted (associated data impersonation || reason || id). The row
-- is append-mostly: the only allowed update ends it, once, by setting ended_at and end_reason
-- (every other column stays unchanged). No deletes, no truncate. Every request made while
-- looking along also writes an audit_log row (ids and the function name only).
CREATE TABLE impersonation (
    id          uuid PRIMARY KEY,
    admin_id    uuid NOT NULL REFERENCES person (id),
    target_id   uuid NOT NULL REFERENCES person (id),
    reason_enc  bytea NOT NULL,
    started_at  timestamptz NOT NULL DEFAULT now(),
    expires_at  timestamptz NOT NULL,
    ended_at    timestamptz,
    end_reason  text CHECK (end_reason IN ('ended', 'expired', 'logout', 'revoked', 'replaced')),
    CHECK (admin_id <> target_id),
    CHECK (expires_at > started_at),
    CHECK ((ended_at IS NULL) = (end_reason IS NULL))
);
-- One open impersonation per admin: a concurrent double start fails for one of them.
CREATE UNIQUE INDEX impersonation_one_open_idx ON impersonation (admin_id) WHERE ended_at IS NULL;
CREATE INDEX impersonation_target_idx ON impersonation (target_id, started_at);
CREATE INDEX impersonation_admin_idx ON impersonation (admin_id, started_at);

CREATE FUNCTION impersonation_end_once() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE'
       AND OLD.ended_at IS NULL
       AND NEW.ended_at IS NOT NULL
       AND (to_jsonb(NEW) - 'ended_at' - 'end_reason') = (to_jsonb(OLD) - 'ended_at' - 'end_reason') THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'impersonation may only be ended once (% not allowed)', TG_OP;
END;
$$;

CREATE TRIGGER impersonation_end_once
    BEFORE UPDATE OR DELETE ON impersonation
    FOR EACH ROW EXECUTE FUNCTION impersonation_end_once();

CREATE TRIGGER impersonation_no_truncate
    BEFORE TRUNCATE ON impersonation
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_truncate();
