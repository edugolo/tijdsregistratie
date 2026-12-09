-- A personal fixed break per ISO weekday, in minutes. NULL means "the break of the site" (the
-- site's break_minutes), 0 means no break that day; the threshold stays the site's
-- break_after_minutes. The maximum is `domain::MAX_BREAK_MINUTES`.
ALTER TABLE work_schedule
    ADD COLUMN break_minutes smallint CHECK (break_minutes BETWEEN 0 AND 600);
