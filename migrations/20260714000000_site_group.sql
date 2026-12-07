-- Groups of sites ("Groepen van vestigingen"): a school with several campuses, or a region. A site
-- belongs to at most one group. Organisation configuration, not personal data: the name and the
-- cost centre are plaintext like a site name. A group with sites cannot be deleted (RESTRICT); the
-- repository and the server say so before the database has to. Mutations are audited.
CREATE TABLE site_group (
    id          uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name        text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    cost_centre text CHECK (cost_centre IS NULL OR length(cost_centre) BETWEEN 1 AND 50),
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX site_group_name_idx ON site_group (lower(name));

ALTER TABLE site ADD COLUMN group_id uuid REFERENCES site_group (id) ON DELETE RESTRICT;
CREATE INDEX site_group_id_idx ON site (group_id);
