# testnet e2e — `preflight`

Written by `tests/e2e` on the run itself. Regenerate with:

```sh
cargo test -p fort-e2e --test journeys preflight -- --ignored --nocapture
```

```console
$ stellar contract invoke --id CBOBG4NQQXQK7M6XRA3MRK4ZMHDPZFUX5SICQ5TSPNIAMAMKVWPY4PN5 --network testnet --source fortress-deployer -- base_asset
"CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA"
[stderr] ℹ️  Simulation identified as read-only. Send by rerunning with `--send=yes`.
```

```console
$ stellar contract invoke --id CBOBG4NQQXQK7M6XRA3MRK4ZMHDPZFUX5SICQ5TSPNIAMAMKVWPY4PN5 --network testnet --source fortress-deployer -- protocols
[]
[stderr] ℹ️  Simulation identified as read-only. Send by rerunning with `--send=yes`.
```

```console
$ stellar contract invoke --id CAPGYERTOZNN2SMM54R55TAKOJXQZXJ7OXIBJSP6PARYZUWOXJC74NJA --network testnet --source fortress-deployer -- protocols
["aqua"]
[stderr] ℹ️  Simulation identified as read-only. Send by rerunning with `--send=yes`.
```

```console
$ stellar contract invoke --id CBOBG4NQQXQK7M6XRA3MRK4ZMHDPZFUX5SICQ5TSPNIAMAMKVWPY4PN5 --network testnet --source fortress-deployer -- is_paused
false
[stderr] ℹ️  Simulation identified as read-only. Send by rerunning with `--send=yes`.
```

```console
$ stellar contract invoke --id CCF5S4GAML4LKTBPLMYBU63FN7ZOAPMLBDBKHH2VNW5URBR3EF6L5VXH --network testnet --source fortress-deployer -- keeper
"GCUJTNOAUMO4I4CISRYJA2FSMPRFHZP3MAHGMUM7S3ZNCHZ22QL5H424"
[stderr] ℹ️  Simulation identified as read-only. Send by rerunning with `--send=yes`.
```

> deployment matches the configured ids, registry keys and roles

