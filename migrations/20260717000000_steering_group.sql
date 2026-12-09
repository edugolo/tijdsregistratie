-- Steering groups ("sturingsgroepen"): which school the hours of a day belong to for the payroll
-- processing, for example the code of the social secretariat. Organisation configuration, not
-- personal data: code and name are plaintext. Separate from the cost centre of a site or a group
-- of sites, which belongs to a place.
-- The code is 1 to 20 characters from A-Z a-z 0-9 -, the first a letter or digit, unique without regard to case. A code
-- cannot change once a link uses it (the server says so); deactivating keeps every link.
CREATE TABLE steering_group (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    code       text NOT NULL CHECK (code COLLATE "C" ~ '^[0-9A-Za-z][0-9A-Za-z-]{0,19}$'),
    name       text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    active     boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX steering_group_code_idx ON steering_group (lower(code));
CREATE UNIQUE INDEX steering_group_name_idx ON steering_group (lower(name));

-- The steering group of a person, versioned: a row is valid from `valid_from` (a local date)
-- until the next row of the same person and site. `site_id` NULL is the person's default;
-- `steering_group_id` NULL means "as the default" on a site row and "none" on a default row.
-- Ids and dates only, so plaintext is fine. Rows are never deleted while the person has history.
CREATE TABLE person_steering_group (
    id                uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id         uuid NOT NULL REFERENCES person (id),
    site_id           uuid REFERENCES site (id),
    steering_group_id uuid REFERENCES steering_group (id) ON DELETE RESTRICT,
    valid_from        date NOT NULL,
    created_by        uuid REFERENCES person (id),
    created_at        timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT person_steering_group_version_key
        UNIQUE NULLS NOT DISTINCT (person_id, site_id, valid_from)
);
CREATE INDEX person_steering_group_group_idx ON person_steering_group (steering_group_id);
-- Deleting a person looks for the links they made.
CREATE INDEX person_steering_group_created_by_idx ON person_steering_group (created_by);
