-- New API key scope `export-profiles:write`: create and update custom export profiles.
ALTER TABLE api_key DROP CONSTRAINT api_key_scopes_check;
ALTER TABLE api_key ADD CONSTRAINT api_key_scopes_check
    CHECK (cardinality(scopes) > 0
           AND scopes <@ ARRAY['people:read', 'people:write', 'hours:read', 'export:read',
                               'export-profiles:write']);
