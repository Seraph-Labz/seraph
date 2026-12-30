# seraph
Cross-chain transaction explorer — Rust indexer for EVM chains, Solana, and Cosmos bridge protocols

## Development setup

Enable the repo's git hooks (pre-commit runs `cargo fmt --check` + `cargo clippy -D warnings`, mirroring CI; commit-msg enforces Conventional Commits):

```sh
git config core.hooksPath .githooks
```

## Indexer

```sh
cargo run -p indexer                      # follow every chain
cargo run -p indexer -- tx polygon 0x...  # read one transaction, then stop
```

Seven chains are read through Alchemy: Ethereum, Arbitrum, Optimism, Base, Polygon, BNB Chain and Avalanche. HyperEVM and Robinhood Chain use their own public nodes and need no key.

## API

Serves what the indexer has stored. It needs only `DATABASE_URL`, plus an optional `PORT` (default 3000). The indexer applies the database migrations, so run it at least once first.

```sh
PORT=8080 cargo run -p api
```

| Route | Returns |
| --- | --- |
| `GET /health` | 200 if the database answers, 503 if not |
| `GET /v1/tx/{hash}` | The transfers in a transaction. Accepts the source or destination hash |
| `GET /v1/wallet/{address}` | Transfers a wallet sent or received, newest first |
| `GET /v1/overview` | The last 24 hours: crossings, corridors, protocols, the latest transfers and those still in motion |
| `GET /v1/route?protocol&from&to` | How a protocol performed between two chains over the last 24 hours |

The wallet route takes `limit` (1 to 100, default 25) and `before`, which is the `next_cursor` of the previous page.

Failures look like `{"error": {"code": "invalid_hash", "message": "..."}}`.

A transfer is `pending` while the bridge waits for the source chain to finalize (`finality` says how far along it is), `inflight` once it is free to deliver, and `completed` when it arrives. It is `failed` when an Across transfer passes its deadline and the destination chain confirms that nobody filled it. Across then refunds the sender; refunds are not indexed yet.

Only Across and CCTP arrivals are indexed so far. When `delivery_tracked` is `false`, Seraph cannot see the transfer arrive, so read `pending` as "sent", not "still on its way".

Tests that need Postgres are skipped by default. `docker compose up -d postgres && make test-db` runs them.
