-- A GitHub account can be blocked on its own: `/block github:<id>`. This only allows
-- one more value. The previous version keeps such a block in force, but shows it in
-- /blocked as a repository.
ALTER TABLE blocks
    DROP CONSTRAINT blocks_target_kind_check,
    ADD CONSTRAINT blocks_target_kind_check CHECK (target_kind IN ('person', 'repo', 'github'));
