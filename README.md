# XinuRustyFarm (skeleton)

A from-scratch Rust rebuild of ArchiSteamFarm's behaviour — see
[BLUEPRINT.md](BLUEPRINT.md) for the module mapping, compatibility contracts
and phased plan. ASF (Apache-2.0) is the specification and behavioural
oracle; no ASF code is copied.

```sh
cargo build
cargo test
cargo run -p xrfarm -- --config config --dry-run
```

> The skeleton never connects to Steam: bots run against a fake client.
> Live testing needs an explicit, scoped decision (accounts, Steam ToS).

## License

Xinu Rusty Farm is licensed under the [MIT License](LICENSE) —
Copyright (c) 2026 Viko. ArchiSteamFarm, used as the specification and
behavioural oracle, is a separate project under the Apache License 2.0;
attributions for ASF-derived material are kept in the source where they
appear.
