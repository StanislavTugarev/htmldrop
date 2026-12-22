-- M4: everything needed to resume waiting for a deploy after a restart.
-- NULL in rows written before this migration; those are never resumed.

ALTER TABLE publications
    ADD COLUMN title           TEXT,
    ADD COLUMN content_sha256  BYTEA,   -- NULL for deletions: the page should be gone
    ADD COLUMN chat_id         BIGINT,  -- status message, edited when the deploy ends
    ADD COLUMN message_id      INT;
