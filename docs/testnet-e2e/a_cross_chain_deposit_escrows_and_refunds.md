# testnet e2e — `a_cross_chain_deposit_escrows_and_refunds`

Written by `tests/e2e` on the run itself. Regenerate with:

```sh
cargo test -p fort-e2e --test journeys a_cross_chain_deposit_escrows_and_refunds -- --ignored --nocapture
```

```console
$ stellar contract invoke --id CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA --network testnet --source fortress-deployer -- balance --id GCMM6IMS35HRVIEG37VUYWPUOBLENYTNRQOETMYGMHT24E7ZDUIEZKEV
"665905699"
[stderr] ℹ️  Simulation identified as read-only. Send by rerunning with `--send=yes`.
```

```console
$ stellar contract invoke --id CCF5S4GAML4LKTBPLMYBU63FN7ZOAPMLBDBKHH2VNW5URBR3EF6L5VXH --network testnet --source fortress-deployer -- escrowed --token CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA
"10000000"
[stderr] ℹ️  Simulation identified as read-only. Send by rerunning with `--send=yes`.
```

```console
$ stellar contract invoke --id CCF5S4GAML4LKTBPLMYBU63FN7ZOAPMLBDBKHH2VNW5URBR3EF6L5VXH --network testnet --source fortress-deployer -- deposit --sender GCMM6IMS35HRVIEG37VUYWPUOBLENYTNRQOETMYGMHT24E7ZDUIEZKEV --token CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA --amount 10000000 --dest_chain 2 --recipient 0909090909090909090909090909090909090909090909090909090909090909 --receive_token 0808080808080808080808080808080808080808080808080808080808080808
"a2ee66056f66edcb30a50ecca8abb146db18cc695492b8878c33fb41eb7d9e4a"
[stderr] ℹ️  Simulating transaction…
ℹ️  Signing transaction: 1946c3fab629b7ccac42fa098e5e1d673660ded41d0da4ffdd938a7f7c27415c
🌎 Sending transaction…
✅ Transaction submitted successfully!
🔗 https://stellar.expert/explorer/testnet/tx/1946c3fab629b7ccac42fa098e5e1d673660ded41d0da4ffdd938a7f7c27415c
📅 CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA - Success - Event: [{"symbol":"transfer"},{"address":"GCMM6IMS35HRVIEG37VUYWPUOBLENYTNRQOETMYGMHT24E7ZDUIEZKEV"},{"address":"CCF5S4GAML4LKTBPLMYBU63FN7ZOAPMLBDBKHH2VNW5URBR3EF6L5VXH"},{"string":"USDC:GBBD47IF6LWK7P7MDEVSCWR7DPUWV3NY3DTQEVFL4NAT4AQH3ZLLFLA5"}] = {"i128":"10000000"}
📅 CCF5S4GAML4LKTBPLMYBU63FN7ZOAPMLBDBKHH2VNW5URBR3EF6L5VXH - Success - Event: DepositRequested (deposit_requested), id: "a2ee66056f66edcb30a50ecca8abb146db18cc695492b8878c33fb41eb7d9e4a", sender: "GCMM6IMS35HRVIEG37VUYWPUOBLENYTNRQOETMYGMHT24E7ZDUIEZKEV", token: "CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA", amount: "10000000", dest_chain: 2, recipient: "0909090909090909090909090909090909090909090909090909090909090909", receive_token: "0808080808080808080808080808080808080808080808080808080808080808"
```

```console
$ stellar contract invoke --id CCF5S4GAML4LKTBPLMYBU63FN7ZOAPMLBDBKHH2VNW5URBR3EF6L5VXH --network testnet --source fortress-deployer -- escrowed --token CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA
"20000000"
[stderr] ℹ️  Simulation identified as read-only. Send by rerunning with `--send=yes`.
```

```console
$ stellar contract invoke --id CBIELTK6YBZJU5UP2WWQEUCYKLPU6AUNZ2BQ4WWFEIE3USCIHMXQDAMA --network testnet --source fortress-deployer -- balance --id GCMM6IMS35HRVIEG37VUYWPUOBLENYTNRQOETMYGMHT24E7ZDUIEZKEV
"655905699"
[stderr] ℹ️  Simulation identified as read-only. Send by rerunning with `--send=yes`.
```

```console
$ stellar contract invoke --id CCF5S4GAML4LKTBPLMYBU63FN7ZOAPMLBDBKHH2VNW5URBR3EF6L5VXH --network testnet --source fortress-deployer -- fail_deposit --caller GCUJTNOAUMO4I4CISRYJA2FSMPRFHZP3MAHGMUM7S3ZNCHZ22QL5H424 --id a2ee66056f66edcb30a50ecca8abb146db18cc695492b8878c33fb41eb7d9e4a
4241216
[stderr] ℹ️  Simulating transaction…
ℹ️  Signing transaction: e4066580e3fe07548ad5e3da4dbe7f18f506b6a052b38f941eff9c860c4ced4f
🌎 Sending transaction…
✅ Transaction submitted successfully!
🔗 https://stellar.expert/explorer/testnet/tx/e4066580e3fe07548ad5e3da4dbe7f18f506b6a052b38f941eff9c860c4ced4f
📅 CCF5S4GAML4LKTBPLMYBU63FN7ZOAPMLBDBKHH2VNW5URBR3EF6L5VXH - Success - Event: DepositFailed (deposit_failed), id: "a2ee66056f66edcb30a50ecca8abb146db18cc695492b8878c33fb41eb7d9e4a", sender: "GCMM6IMS35HRVIEG37VUYWPUOBLENYTNRQOETMYGMHT24E7ZDUIEZKEV", refundable_at: 4241216
```

> deposit escrowed and failed; refund correctly refused before the delay. Re-run with FORT_E2E_RESUME once REFUND_DELAY_LEDGERS (17,280 ledgers, ~24h) have passed to complete the refund leg.

