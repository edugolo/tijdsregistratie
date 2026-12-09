-- An export per steering group. `steering_group_ids` is NULL for an export per site; a group
-- export lists its groups here and may have no site of its own (`site_ids` is then empty: the
-- sites it relied on are in `validated_site_ids`).
ALTER TABLE export_batch ADD COLUMN steering_group_ids uuid[];
ALTER TABLE export_batch DROP CONSTRAINT export_batch_site_ids_check;
ALTER TABLE export_batch ADD CONSTRAINT export_batch_scope_check
    CHECK (cardinality(site_ids) > 0
           OR (steering_group_ids IS NOT NULL AND cardinality(steering_group_ids) > 0));
