-- M7: replacing a page, and comparing the list of pages with the repository. This
-- only adds things: after a rollback the previous version has to work on this schema.

ALTER TABLE spaces
    -- When the pages may be compared with the repository again. NULL: at any time.
    ADD COLUMN next_sync_at  TIMESTAMPTZ;

ALTER TABLE pages
    -- Git's hash of the meta.json that the title was read from. NULL: not read yet.
    ADD COLUMN meta_sha  TEXT;

ALTER TABLE pending_uploads
    -- The page that this draft replaces. No foreign key: when the page is gone, the
    -- draft has to be refused, not to turn into a new page.
    ADD COLUMN page_id  UUID;

-- Who has pressed "Replace" and is going to send a file. Lives for 15 minutes. Goes
-- away with the person or the page, also when the previous version deletes them.
CREATE TABLE replacements (
    tg_id       BIGINT PRIMARY KEY REFERENCES users (tg_id) ON DELETE CASCADE,
    page_id     UUID NOT NULL REFERENCES pages (id) ON DELETE CASCADE,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
