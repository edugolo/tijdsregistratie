-- Contract types (lastenboek 6.7): what kind of contract a person has, for example
-- "Contractueel", "Flexi-job" or "Student". The list differs per organisation, so it is
-- configuration, not personal data: code and label are plaintext.
-- The code is 1 to 20 characters from A-Z a-z 0-9 _ -, the first a letter or digit, and unique
-- without regard to case; it is what the export and the API hand out. Deactivating a type keeps
-- every assignment; only active types can be assigned.
CREATE TABLE contract_type (
    id         uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    code       text NOT NULL
               CHECK (code COLLATE "C" ~ '^[A-Za-z0-9][A-Za-z0-9_-]{0,19}$'),
    label      text NOT NULL CHECK (length(label) BETWEEN 1 AND 60),
    active     boolean NOT NULL DEFAULT true,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX contract_type_code_idx ON contract_type (lower(code));

-- The type of a person is an id (so plaintext is fine); NULL when the person has none.
ALTER TABLE person ADD COLUMN contract_type_id uuid REFERENCES contract_type (id);
