-- Signals for missing registrations (lastenboek 6.1): from which moment a day without a start, or
-- a start without a stop, needs attention on "Vandaag" and in Uren. Organisation-wide defaults on
-- organisation_settings; a school may override either value, NULL meaning "as the organisation".
-- Configuration, not personal data, so plaintext. The start time is a local time of day in the
-- organisation time zone (NULL on the organisation = signal off).

ALTER TABLE organisation_settings
    ADD COLUMN missing_start_after time DEFAULT '10:00',
    ADD COLUMN missing_stop_after_minutes integer NOT NULL DEFAULT 720
        CHECK (missing_stop_after_minutes BETWEEN 1 AND 1440);

ALTER TABLE site
    ADD COLUMN missing_start_after time,
    ADD COLUMN missing_stop_after_minutes integer
        CHECK (missing_stop_after_minutes BETWEEN 1 AND 1440);
