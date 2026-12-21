-- M3: listing and deleting pages.

ALTER TABLE pages
    -- Buttons refer to pages by id: a path does not fit into callback_data.
    ADD COLUMN id UUID NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    -- Set while a deletion is running, so that two presses do not open two PRs.
    ADD COLUMN deleting_since TIMESTAMPTZ;
