-- Identify an event by the log that produced it, not by its transaction.
--
-- One transaction routinely emits several bridge events: every Stargate taxi
-- transfer logs a LayerZero PacketSent right before its own OFTSent. The old
-- UNIQUE (source_tx_hash, source_chain) kept whichever landed first and silently
-- dropped the rest.
ALTER TABLE cross_chain_events
    -- Which side of the journey the log was emitted on. For 'dest' rows,
    -- source_tx_hash and source_chain still describe the emitting transaction.
    ADD COLUMN direction    TEXT   NOT NULL DEFAULT 'source'
                            CHECK (direction IN ('source', 'dest')),
    -- -1 marks rows written before this migration, whose index was not recorded.
    ADD COLUMN log_index    BIGINT NOT NULL DEFAULT -1,
    -- NULL only on rows written before this migration.
    ADD COLUMN block_number BIGINT,
    -- When the event happened on chain. created_at is when we indexed it, which
    -- is wrong by the full age of the event during a backfill.
    ADD COLUMN block_time   TIMESTAMPTZ;

-- Best available approximation for existing rows.
UPDATE cross_chain_events SET block_time = created_at;

-- New rows must state all of these explicitly.
ALTER TABLE cross_chain_events
    ALTER COLUMN direction  DROP DEFAULT,
    ALTER COLUMN log_index  DROP DEFAULT,
    ALTER COLUMN block_time SET NOT NULL;

ALTER TABLE cross_chain_events
    DROP CONSTRAINT uq_event_source,
    ADD CONSTRAINT uq_event_log UNIQUE (source_chain, source_tx_hash, log_index);

-- Wallet history is listed by on-chain time; this also covers sender-only lookups.
DROP INDEX idx_events_sender_address;
CREATE INDEX idx_events_sender_block_time
    ON cross_chain_events (sender_address, block_time DESC);
