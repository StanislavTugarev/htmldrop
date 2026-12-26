-- Nothing reads these columns. Until the bot is open to everyone, migrations may
-- remove things (SPEC.md, section 5), so before a rollback to a version without this
-- migration they have to be put back, see deploy/README.md.
ALTER TABLE spaces DROP COLUMN auth_kind;
ALTER TABLE users DROP COLUMN created_at;
ALTER TABLE invites DROP COLUMN created_at;
