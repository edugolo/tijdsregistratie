-- Margin on the daily difference: how many minutes a day may deviate from the contract and still
-- count as on time (lastenboek: 08:01-17:00 is not one minute short). Applies to the "Verschil"
-- only; worked minutes, registered times and the payroll export stay exact. Organisation-wide
-- value on organisation_settings (0 = no margin); a school may override it, NULL meaning "as the
-- organisation". Configuration, not personal data, so plaintext.

ALTER TABLE organisation_settings
    ADD COLUMN difference_margin_minutes integer NOT NULL DEFAULT 0
        CHECK (difference_margin_minutes BETWEEN 0 AND 60);

ALTER TABLE site
    ADD COLUMN difference_margin_minutes integer
        CHECK (difference_margin_minutes BETWEEN 0 AND 60);
