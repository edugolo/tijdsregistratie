-- Days off (school holidays, public holidays, a closed day): on such a day the contract minutes
-- of everybody it covers count as 0, so there are no missing-start or early/late-stop signals and
-- no negative difference; worked minutes stay exact. A row covers the organisation (site_id NULL)
-- or one site, for first_day to last_day inclusive (local dates, at most 366 days). Organisation
-- configuration, not personal data: the label is plaintext like a site name or a contract type.
-- Rows are deletable (configuration, not a time event); creation and deletion are audited.
CREATE TABLE day_off (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    site_id    uuid REFERENCES site (id),
    first_day  date NOT NULL,
    last_day   date NOT NULL,
    label      text NOT NULL CHECK (length(label) BETWEEN 2 AND 80),
    created_at timestamptz NOT NULL DEFAULT now(),
    created_by uuid NOT NULL REFERENCES person (id),
    CHECK (last_day >= first_day),
    CHECK (last_day - first_day <= 365)
);
CREATE INDEX day_off_days_idx ON day_off (first_day, last_day);
