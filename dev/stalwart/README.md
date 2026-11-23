# Local Stalwart

A throwaway Stalwart (`stalwartlabs/stalwart:v0.16`, the owner's version) for
developing and testing `doormat-jmap`. Needs Docker and `python3`.

```sh
dev/stalwart/up.sh          # start; provisions and seeds on first run
dev/stalwart/up.sh --reset  # wipe all data and start over
dev/stalwart/up.sh --restart  # restart it, data kept (push reconnect tests)
docker compose -f dev/stalwart/compose.yaml down   # stop
```

- JMAP: `http://127.0.0.1:18080` (localhost only), SMTP in: `127.0.0.1:10025`.
- Account `alice@doormat.test` / `doormat-dev-password`, alias
  `shop@doormat.test`, catch-all for the rest of `doormat.test`.
- Admin `admin` / `doormat-dev-admin` (WebUI at `/admin`) is Stalwart's
  recovery administrator, set in `compose.yaml`. It is fine only here.
- Fixtures: 25 imported messages (plain, HTML-only with List-Unsubscribe,
  alternative, PDF attachment, inline image; one in Junk) and two real SMTP
  deliveries (alias and catch-all) that the spam filter puts in Junk.
- 0.16 keeps its configuration in the data store. `up.sh` writes only the
  store location (`config.json`), then loads the rest through the management
  API in recovery mode (`provision.py`), as the 0.16 "Declarative
  deployments" docs describe.
- `cargo test -p doormat-jmap` uses this server and creates a separate domain
  and account per test; without the server those tests print `SKIPPED`.
