-- M0: users, spaces, memberships, invites.
-- Tables for pages, publications and pending uploads arrive with M2.

CREATE TABLE users (
    tg_id       BIGINT PRIMARY KEY,
    username    TEXT,
    first_name  TEXT NOT NULL DEFAULT '',
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE spaces (
    id               UUID PRIMARY KEY,
    owner_tg_id      BIGINT NOT NULL REFERENCES users (tg_id),
    github_owner     TEXT NOT NULL,
    github_repo      TEXT NOT NULL,
    auth_kind        TEXT NOT NULL CHECK (auth_kind IN ('pat', 'app')),
    installation_id  BIGINT,
    pages_base_url   TEXT NOT NULL,
    created_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (github_owner, github_repo)
);

CREATE TABLE memberships (
    space_id    UUID NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    tg_id       BIGINT NOT NULL REFERENCES users (tg_id),
    role        TEXT NOT NULL CHECK (role IN ('owner', 'member')),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (space_id, tg_id)
);

CREATE INDEX memberships_tg_id_idx ON memberships (tg_id);

CREATE TABLE invites (
    code        TEXT PRIMARY KEY,
    space_id    UUID NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    created_by  BIGINT NOT NULL REFERENCES users (tg_id),
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at  TIMESTAMPTZ NOT NULL,
    max_uses    INT NOT NULL CHECK (max_uses > 0),
    uses        INT NOT NULL DEFAULT 0
);
