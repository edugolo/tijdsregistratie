-- The optional e-mail channel for notifications: an admin switches it on and gives the SMTP
-- server in the platform settings. Notices that go out as Web Push (forgot to stop, early and late
-- stops, closed follow-up periods) then also go by e-mail to people without a push subscription
-- who have an e-mail address (person.email_enc).
--
-- The host, port, security and sender are organisation configuration, plain like site data. The
-- user name and the password are credentials: encrypted (associated data
-- organisation_settings || smtp_username | smtp_password || the all-zero-but-last uuid of row 1)
-- and the password is never returned to the browser. Secrets set in the environment are not an
-- option here: this is database configuration only.
ALTER TABLE organisation_settings
    ADD COLUMN smtp_enabled      boolean NOT NULL DEFAULT false,
    ADD COLUMN smtp_host         text NOT NULL DEFAULT '' CHECK (length(smtp_host) <= 253),
    ADD COLUMN smtp_port         integer NOT NULL DEFAULT 587 CHECK (smtp_port BETWEEN 1 AND 65535),
    ADD COLUMN smtp_security     text NOT NULL DEFAULT 'starttls'
        CHECK (smtp_security IN ('starttls', 'tls', 'none')),
    ADD COLUMN smtp_username_enc bytea,
    ADD COLUMN smtp_password_enc bytea,
    ADD COLUMN smtp_from_address text NOT NULL DEFAULT '' CHECK (length(smtp_from_address) <= 254),
    ADD COLUMN smtp_from_name    text NOT NULL DEFAULT '' CHECK (length(smtp_from_name) <= 200);
