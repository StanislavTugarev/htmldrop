-- M2: published pages, publication audit log and upload drafts.

CREATE TABLE pages (
    space_id      UUID NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    path          TEXT NOT NULL,  -- pages/<slug> or p/<id>
    listed        BOOLEAN NOT NULL,
    title         TEXT NOT NULL,
    author_tg_id  BIGINT NOT NULL REFERENCES users (tg_id),
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (space_id, path)
);

CREATE TABLE publications (
    id          UUID PRIMARY KEY,
    space_id    UUID NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    path        TEXT NOT NULL,
    tg_id       BIGINT NOT NULL REFERENCES users (tg_id),
    action      TEXT NOT NULL CHECK (action IN ('publish', 'update', 'delete')),
    pr_number   INT,
    merge_sha   TEXT,
    status      TEXT NOT NULL
                CHECK (status IN ('started', 'merged', 'deployed', 'deploy_timeout', 'failed')),
    error       TEXT,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Rate limit: publications by a user in the last hour.
CREATE INDEX publications_tg_id_created_at_idx ON publications (tg_id, created_at);

-- Dialog state between "sent a file" and "pressed Publish". Lives for one hour.
CREATE TABLE pending_uploads (
    id             UUID PRIMARY KEY,
    tg_id          BIGINT NOT NULL REFERENCES users (tg_id),
    space_id       UUID NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    html           BYTEA NOT NULL,
    file_name      TEXT NOT NULL,
    title          TEXT NOT NULL,
    description    TEXT,
    slug           TEXT NOT NULL,           -- used while listed
    unlisted_id    TEXT NOT NULL,           -- used while unlisted
    listed         BOOLEAN NOT NULL DEFAULT true,
    awaiting_slug  BOOLEAN NOT NULL DEFAULT false,
    publishing     BOOLEAN NOT NULL DEFAULT false,
    chat_id        BIGINT,                  -- preview message, to edit it later
    message_id     INT,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX pending_uploads_tg_id_idx ON pending_uploads (tg_id);
