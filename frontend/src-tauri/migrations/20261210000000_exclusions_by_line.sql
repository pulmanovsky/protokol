-- «Не включати в документ» belongs to the line it was made on. Lines that
-- overlap in time (two people at once, a word shared at the seam) no longer
-- take each other's mark. Marks made earlier have no line and keep working
-- by time until a line of that meeting is marked again.
ALTER TABLE segment_exclusions ADD COLUMN segment_id TEXT;
CREATE INDEX IF NOT EXISTS idx_segment_exclusions_segment ON segment_exclusions(segment_id);
