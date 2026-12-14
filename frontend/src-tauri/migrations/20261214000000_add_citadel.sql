-- «Надіслати в Citadel»: each meeting's sending.
-- One row per meeting sent. `body` is the exact request kept only while it
-- waits for the network; it is cleared once Citadel answers for good.
CREATE TABLE IF NOT EXISTS citadel_sends (
    meeting_id TEXT PRIMARY KEY NOT NULL,
    external_id TEXT NOT NULL,
    state TEXT NOT NULL,
    body TEXT,
    people INTEGER NOT NULL DEFAULT 0,
    tries INTEGER NOT NULL DEFAULT 0,
    next_try_at TEXT,
    sent_at TEXT,
    kept_as_edited INTEGER,
    last_error TEXT,
    updated_at TEXT NOT NULL
);
