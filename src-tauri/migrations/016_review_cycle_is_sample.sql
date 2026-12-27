-- Tag bundled sample review cycles so clearing the sample company can tell
-- them apart from cycles the user created. Employees got the same mark in 014;
-- ratings, reviews and eNPS rows belong to an employee and need none.
ALTER TABLE review_cycles ADD COLUMN is_sample INTEGER NOT NULL DEFAULT 0;

-- Heal installs that loaded the sample company before this change. The bundled
-- cycles have fixed ids that have never changed; user-created cycles get UUIDs.
UPDATE review_cycles SET is_sample = 1
WHERE id IN ('rc_2023_annual', 'rc_2024_annual', 'rc_2025_q1');
