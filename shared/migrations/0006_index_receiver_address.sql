-- Wallet history covers transfers a wallet received as well as those it sent.
-- Mirrors idx_events_sender_block_time from 0005.
CREATE INDEX idx_events_receiver_block_time
    ON cross_chain_events (receiver_address, block_time DESC)
    WHERE receiver_address IS NOT NULL;
