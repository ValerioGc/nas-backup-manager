-- Key that encrypted each copy, `default` or the key of the rule, NULL for a readable copy. An
-- encrypting rule writes again the copies made with another key.
ALTER TABLE rule_files ADD COLUMN sealed_with TEXT;
