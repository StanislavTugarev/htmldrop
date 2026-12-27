-- The language of a person: from Telegram at the first message, then from /language.
ALTER TABLE users ADD COLUMN language TEXT CHECK (language IN ('en', 'es', 'ru'));
-- The pages of /connect are in the language of whoever started connecting.
ALTER TABLE connect_requests ADD COLUMN language TEXT CHECK (language IN ('en', 'es', 'ru'));
