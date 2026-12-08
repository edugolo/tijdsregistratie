-- The code HMAC is removed as soon as the code is used up (confirmed, five wrong tries or the
-- address removed); the row stays for the daily count and the tries, and is purged a day after it
-- expired.
ALTER TABLE email_verification ALTER COLUMN code_hmac DROP NOT NULL;
