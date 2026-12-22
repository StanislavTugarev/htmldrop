-- A publication replaced by a newer one before its deploy was confirmed.

ALTER TABLE publications
    DROP CONSTRAINT publications_status_check,
    ADD CONSTRAINT publications_status_check CHECK (
        status IN ('started', 'merged', 'deployed', 'deploy_timeout', 'superseded', 'failed')
    );
