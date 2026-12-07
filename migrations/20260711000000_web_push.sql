-- Web Push: a person opts in per browser (a push subscription) and the server sends short
-- notices, the first being "forgot to stop". The endpoint is a capability URL of the push service
-- and the two keys decrypt what is sent to it, so both are personal data: encrypted (associated
-- data push_subscription || endpoint | keys || id). endpoint_hash is an HMAC with the blind index
-- key, so subscribing the same browser twice finds its row without storing the endpoint. A
-- subscription is deleted when the push service answers 404/410, on opt-out, when the person is
-- deactivated, and after repeated failures. Configuration of the sender (the VAPID key) is not in
-- the database.
CREATE TABLE push_subscription (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id       uuid NOT NULL REFERENCES person (id),
    endpoint_enc    bytea NOT NULL,
    keys_enc        bytea NOT NULL,
    endpoint_hash   bytea NOT NULL UNIQUE,
    created_at      timestamptz NOT NULL DEFAULT now(),
    last_success_at timestamptz,
    failed_count    integer NOT NULL DEFAULT 0 CHECK (failed_count >= 0)
);
CREATE INDEX push_subscription_person_idx ON push_subscription (person_id, created_at);

-- Which notice went to whom on which local day: each kind goes at most once per person per day,
-- also with several app instances running (the insert decides who sends). Ids and dates only;
-- rows older than the retention period are purged with the other retention data.
CREATE TABLE push_notice_sent (
    person_id uuid NOT NULL REFERENCES person (id),
    kind      text NOT NULL CHECK (length(kind) BETWEEN 1 AND 40),
    day       date NOT NULL,
    sent_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (person_id, kind, day)
);
CREATE INDEX push_notice_sent_day_idx ON push_notice_sent (day);
