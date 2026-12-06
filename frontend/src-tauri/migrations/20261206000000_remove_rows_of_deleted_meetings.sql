-- Rows of records deleted before 0.4.13: these tables have no foreign key to
-- meetings, so deleting a record left its edits, checked lines and speaker
-- choices behind. A document that was approved stays for the learning (it is
-- forgotten in «Навчання»); a draft that never was goes.
DELETE FROM edit_journal WHERE meeting_id NOT IN (SELECT id FROM meetings);
DELETE FROM segment_edits WHERE meeting_id NOT IN (SELECT id FROM meetings);
DELETE FROM segment_exclusions WHERE meeting_id NOT IN (SELECT id FROM meetings);
DELETE FROM segment_reviews WHERE meeting_id NOT IN (SELECT id FROM meetings);
DELETE FROM speaker_overrides WHERE meeting_id NOT IN (SELECT id FROM meetings);
DELETE FROM voice_profile_exclusions WHERE meeting_id NOT IN (SELECT id FROM meetings);
DELETE FROM protocol_revisions WHERE approved_at IS NULL AND meeting_id NOT IN (SELECT id FROM meetings);
