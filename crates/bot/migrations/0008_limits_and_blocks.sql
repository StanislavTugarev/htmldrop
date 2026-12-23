-- M6b: blocking people and spaces, and a limit on /connect. This only adds things:
-- after a rollback the previous version has to work on this schema. It does not know
-- about blocks, so they are not in force until the new version is back.

-- One decision of the bot's administrator is one or several rows: the target itself
-- and what is blocked together with it. Unblocking the target removes all of them,
-- but not the same thing blocked by another decision.
--
-- Only ids, and no foreign keys: a block has to outlive the data of the person.
CREATE TABLE blocks (
    target_kind  TEXT NOT NULL CHECK (target_kind IN ('person', 'repo')),
    target_id    BIGINT NOT NULL,
    kind         TEXT NOT NULL CHECK (kind IN ('person', 'repo', 'github')),
    id           BIGINT NOT NULL,  -- Telegram id, GitHub's repository id or account id
    created_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (target_kind, target_id, kind, id)
);

CREATE INDEX blocks_kind_id_idx ON blocks (kind, id);

-- When a person sent /connect, for the limit. Kept for an hour, also after the
-- person has deleted their data: otherwise that would reset the limit.
CREATE TABLE connect_attempts (
    tg_id       BIGINT NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX connect_attempts_tg_id_created_at_idx ON connect_attempts (tg_id, created_at);
