-- Periodic follow-up: how often a manager looks back at too many and too few hours per person.
-- Organisation-wide value on organisation_settings; a school may override it, NULL meaning "as the
-- organisation". Two-weekly periods are counted in ISO weeks from the anchor Monday 2024-01-01
-- (see domain::follow_up), so they stay the same over time. Configuration, not personal data, so
-- plaintext.

ALTER TABLE organisation_settings
    ADD COLUMN follow_up_period text NOT NULL DEFAULT 'week'
        CHECK (follow_up_period IN ('week', 'two_weeks', 'month'));

ALTER TABLE site
    ADD COLUMN follow_up_period text
        CHECK (follow_up_period IN ('week', 'two_weeks', 'month'));
