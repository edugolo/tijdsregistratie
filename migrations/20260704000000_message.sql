-- Internal messages: a staff member sends a short text to one person, one site or the whole
-- organisation. The body is personal free text, so it is encrypted (associated data
-- message || body || id) and becomes NULL when the retention purge removes it.
-- Recipients are resolved when they read their inbox, by message_reaches(): only active people
-- are recipients; a person message reaches that person, a site message everyone whose earliest
-- employee or manager role at the site existed when the message was sent (a change between the
-- two roles at the same site keeps that moment), an organisation message every active person who
-- existed when it was sent. Nobody gets a message from before they joined. The author never
-- receives their own message. A read receipt is written once per person and message.
-- Rows are never deleted. The only allowed updates are withdrawing a message once
-- (withdrawn_at and withdrawn_by together) and the retention purge (body_enc -> NULL).

ALTER TABLE organisation_settings
    ADD COLUMN message_retention_days integer NOT NULL DEFAULT 365
        CHECK (message_retention_days >= 0),
    ADD COLUMN last_message_purge_count bigint CHECK (last_message_purge_count >= 0);

CREATE TABLE message (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    author_id     uuid NOT NULL REFERENCES person (id),
    audience      text NOT NULL CHECK (audience IN ('person', 'site', 'organisation')),
    person_id     uuid REFERENCES person (id),
    site_id       uuid REFERENCES site (id),
    body_enc      bytea,
    created_at    timestamptz NOT NULL DEFAULT now(),
    withdrawn_at  timestamptz,
    withdrawn_by  uuid REFERENCES person (id),
    CHECK (
        (audience = 'person' AND person_id IS NOT NULL AND site_id IS NULL)
        OR (audience = 'site' AND site_id IS NOT NULL AND person_id IS NULL)
        OR (audience = 'organisation' AND person_id IS NULL AND site_id IS NULL)
    ),
    CHECK ((withdrawn_at IS NULL) = (withdrawn_by IS NULL))
);
CREATE INDEX message_person_idx ON message (person_id);
CREATE INDEX message_site_idx ON message (site_id);
CREATE INDEX message_created_idx ON message (created_at);
-- The inbox prefilter asks for person, site or organisation messages; the partial index makes the
-- organisation arm as indexable as the other two.
CREATE INDEX message_organisation_idx ON message (created_at) WHERE audience = 'organisation';

CREATE TABLE message_receipt (
    message_id  uuid NOT NULL REFERENCES message (id),
    person_id   uuid NOT NULL REFERENCES person (id),
    read_at     timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (message_id, person_id)
);

-- Whether `recipient` receives `msg` now. The same rule serves the inbox, marking as read and
-- the recipient and read counts of the "sent" list.
CREATE FUNCTION message_reaches(msg message, recipient uuid) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT EXISTS (
        SELECT 1 FROM person p
        WHERE p.id = recipient AND p.active AND recipient <> msg.author_id
          AND ((msg.audience = 'person' AND msg.person_id = recipient)
            -- Any site role there that started before the message: a promotion does not make older messages vanish.
            OR (msg.audience = 'site' AND EXISTS (
                   SELECT 1 FROM role_assignment r
                   WHERE r.person_id = recipient AND r.site_id = msg.site_id
                     AND r.role IN ('employee', 'manager')
                     AND r.created_at <= msg.created_at))
            OR (msg.audience = 'organisation' AND p.created_at <= msg.created_at)))
$$;

CREATE FUNCTION message_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        -- Withdrawing, once: withdrawn_at and withdrawn_by together, nothing else changes.
        IF OLD.withdrawn_at IS NULL
           AND NEW.withdrawn_at IS NOT NULL
           AND NEW.withdrawn_by IS NOT NULL
           AND (to_jsonb(NEW) - 'withdrawn_at' - 'withdrawn_by')
               = (to_jsonb(OLD) - 'withdrawn_at' - 'withdrawn_by') THEN
            RETURN NEW;
        END IF;
        -- The retention purge: body_enc to NULL, nothing else changes.
        IF NEW.body_enc IS NULL
           AND (to_jsonb(NEW) - 'body_enc') = (to_jsonb(OLD) - 'body_enc') THEN
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION 'message is insert-only (% not allowed)', TG_OP;
END;
$$;

CREATE TRIGGER message_guard
    BEFORE UPDATE OR DELETE ON message
    FOR EACH ROW EXECUTE FUNCTION message_guard();

CREATE TRIGGER message_no_truncate
    BEFORE TRUNCATE ON message
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_truncate();

CREATE FUNCTION message_receipt_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'message_receipt is append-only (% not allowed)', TG_OP;
END;
$$;

CREATE TRIGGER message_receipt_append_only
    BEFORE UPDATE OR DELETE ON message_receipt
    FOR EACH ROW EXECUTE FUNCTION message_receipt_append_only();

CREATE TRIGGER message_receipt_no_truncate
    BEFORE TRUNCATE ON message_receipt
    FOR EACH STATEMENT EXECUTE FUNCTION forbid_truncate();
