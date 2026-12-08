-- A self-service e-mail address is only used once its owner confirmed it with a code mailed to it,
-- so nobody can have notices (which name employees) sent to somebody else's address.
--
-- email_enc holds the confirmed address and email_verified_at the moment of confirmation; an
-- address in email_enc without email_verified_at is never used. email_pending_enc holds the
-- address that waits for its code (encrypted, associated data person || email_pending || id).
-- Changing the address clears the confirmed one at once.
ALTER TABLE person
    ADD COLUMN email_verified_at timestamptz,
    ADD COLUMN email_pending_enc bytea,
    ADD CONSTRAINT person_email_verified_has_address
        CHECK (email_verified_at IS NULL OR email_enc IS NOT NULL);

-- The code that was mailed: only an HMAC with the blind-index key (never the code), its expiry,
-- the tries used and how many codes were sent today (at most 3 a day, 5 tries per code).
CREATE TABLE email_verification (
    person_id    uuid PRIMARY KEY REFERENCES person (id) ON DELETE CASCADE,
    code_hmac    bytea NOT NULL,
    expires_at   timestamptz NOT NULL,
    attempts     integer NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    issued_on    date NOT NULL,
    issued_today integer NOT NULL CHECK (issued_today >= 1)
);
