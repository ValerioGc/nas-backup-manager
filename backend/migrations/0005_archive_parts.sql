-- Files held by each part of a mirror archive, so only the parts of the changed ones are written
-- again. `part` is the name of the part in the destination and `path` is relative to the origin. A
-- `size` of -1 marks a part to write again as a whole.
CREATE TABLE archive_files (
    rule_id  TEXT    NOT NULL REFERENCES backup_rules(id) ON DELETE CASCADE,
    part     TEXT    NOT NULL,
    path     TEXT    NOT NULL,
    size     INTEGER NOT NULL,
    modified INTEGER NOT NULL,
    PRIMARY KEY (rule_id, part, path)
) STRICT, WITHOUT ROWID;
-- Photos the last run could not rename because they have no dates.
ALTER TABLE backup_rules ADD COLUMN last_run_undated INTEGER NOT NULL DEFAULT 0;
