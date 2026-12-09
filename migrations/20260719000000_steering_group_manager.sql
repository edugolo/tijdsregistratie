-- A manager who also checks the days of a steering group, on every site. Reach by site stays in
-- `role_assignment`; this only adds the days whose steering group the manager is responsible for.
-- A group with a row here counts as in use (the foreign key refuses its delete).
CREATE TABLE steering_group_manager (
    person_id uuid NOT NULL REFERENCES person(id),
    steering_group_id uuid NOT NULL REFERENCES steering_group(id),
    created_by uuid REFERENCES person(id),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (person_id, steering_group_id)
);
CREATE INDEX steering_group_manager_group_idx ON steering_group_manager (steering_group_id);
