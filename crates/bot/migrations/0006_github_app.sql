-- M5: spaces connected through the GitHub App. This only adds things: after a
-- rollback the previous version has to work on this schema.

ALTER TABLE spaces
    -- GitHub's numeric id. A name can be freed and taken by somebody else.
    -- NULL until the bot learns it (spaces created before this migration).
    ADD COLUMN repo_id          BIGINT UNIQUE,
    -- Set while the bot has no access; pages and members are kept.
    ADD COLUMN disconnected_at  TIMESTAMPTZ;

-- One /connect attempt. Secrets are stored as SHA-256. Lives for 15 minutes.
CREATE TABLE connect_requests (
    link_hash     BYTEA PRIMARY KEY,  -- the link sent in Telegram
    browser_hash  BYTEA UNIQUE,       -- cookie of the browser that confirmed it
    state_hash    BYTEA UNIQUE,       -- OAuth state, for one trip to GitHub
    tg_id         BIGINT NOT NULL,    -- may be not in users yet
    username      TEXT,
    first_name    TEXT NOT NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Repositories to choose from, already checked to be administered by the user.
CREATE TABLE connect_options (
    id               UUID PRIMARY KEY,
    tg_id            BIGINT NOT NULL,
    installation_id  BIGINT NOT NULL,
    repo_id          BIGINT NOT NULL,
    github_owner     TEXT NOT NULL,
    github_repo      TEXT NOT NULL,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX connect_options_tg_id_idx ON connect_options (tg_id);
