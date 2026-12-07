-- Web Push notices that belong to one event (an early or late stop): each goes at most once per
-- person and event, also with several app instances running (the insert decides who sends). Ids
-- only; the notice text, which names the employee, is built at send time and never stored. event_id
-- is the id of the recorded stop or of the correction that added it, so it has no foreign key.
-- Rows older than the retention period are purged with the other retention data.
CREATE TABLE push_event_notice (
    person_id uuid NOT NULL REFERENCES person (id),
    event_id  uuid NOT NULL,
    kind      text NOT NULL CHECK (length(kind) BETWEEN 1 AND 40),
    sent_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (person_id, event_id, kind)
);
CREATE INDEX push_event_notice_sent_idx ON push_event_notice (sent_at);
