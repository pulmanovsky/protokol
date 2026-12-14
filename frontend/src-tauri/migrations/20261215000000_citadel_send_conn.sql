-- A meeting waiting for the network belongs to the Citadel connection it was
-- signed for («<address> <key id>»): after connecting another server or key
-- it is not sent there by itself.
ALTER TABLE citadel_sends ADD COLUMN conn TEXT;
