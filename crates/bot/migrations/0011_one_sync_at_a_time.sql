-- One comparison with the repository at a time in a space, and one confirmed removal
-- a minute. This only adds things: the previous version does not look at them.
ALTER TABLE spaces
    -- A comparison is running. Cleared when it ends; after a crash the time runs out.
    ADD COLUMN syncing_until         TIMESTAMPTZ,
    -- When the owner may confirm a removal of many pages again. NULL: at any time.
    ADD COLUMN next_sync_confirm_at  TIMESTAMPTZ;
