-- The home page lists the newest crossings and counts the last day's.
CREATE INDEX idx_events_block_time ON cross_chain_events (block_time DESC, id DESC);
