-- M6: a code from the browser, and checking again that the owner of a space
-- administers its repository. This only adds things: after a rollback the previous
-- version has to work on this schema.

ALTER TABLE spaces
    -- GitHub account of the owner, by its numeric id: a login can change. NULL in
    -- spaces connected before this migration; they wait for a new /connect.
    ADD COLUMN owner_github_id   BIGINT,
    -- When GitHub last said that the owner is an administrator.
    ADD COLUMN admin_checked_at  TIMESTAMPTZ;

ALTER TABLE connect_requests
    ADD COLUMN code_hash   BYTEA,                    -- keyed; set after the GitHub sign-in
    ADD COLUMN code_tries  INT NOT NULL DEFAULT 0;   -- wrong codes so far

-- One attempt per person, even while two versions of the bot run at the same time.
-- A code confirms the repositories of its sender, so there must be no doubt which
-- sign-in they come from.
CREATE UNIQUE INDEX connect_requests_tg_id_idx ON connect_requests (tg_id);

ALTER TABLE connect_options
    ADD COLUMN github_user_id  BIGINT,               -- who signed in to GitHub
    ADD COLUMN position        INT NOT NULL DEFAULT 0,
    -- Set by the right code. An option cannot be used before that.
    ADD COLUMN confirmed       BOOLEAN NOT NULL DEFAULT false;
