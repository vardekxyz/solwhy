# Diagnose Jito bundles

## Look up recent status

```sh
solwhy jito status "$BUNDLE_ID"
```

The command calls Jito mainnet's `getInflightBundleStatuses` and
`getBundleStatuses`. For a provider that exposes both methods on one endpoint,
pass the full RPC URL with `--jito-url`. The two observations can differ
because they use different sources and lookback windows. The in-flight API
covers about five minutes. Its `Failed` status describes failure before
forwarding, with no rejection reason supplied. `Invalid` and empty results
leave the bundle's history unknown. A landed record can supply the slot,
confirmation status, and transaction signatures.

## Import evidence saved by a bot

Put the captured responses for one bundle in a JSON file. The input schema is
`solwhy.jito.evidence.v1`. Here is a submit response with an explicit error
that can be imported without any other evidence.

```json
{
  "schema": "solwhy.jito.evidence.v1",
  "submit": {
    "jsonrpc": "2.0",
    "id": 1,
    "error": {
      "code": -32602,
      "message": "Invalid params"
    }
  }
}
```

```sh
solwhy jito import evidence.json
solwhy jito import - --catalog bot-catalogs < evidence.json
```

Include at least one of `submit`, `events`, or `simulation`. The report
keeps those observations in capture order where applicable.

| Field | What to save |
| --- | --- |
| `bundle_id` | Optional bundle ID returned by the submission API. |
| `signatures` | Optional array of transaction signatures in bundle order. |
| `submit` | The original `sendBundle` JSON-RPC response. A result containing a bundle ID records receipt. An error records the provider's stated rejection. |
| `events` | An array of Searcher `BundleResult` objects in protobuf JSON form. For example, `{"bundleId":"…","rejected":{"simulationFailure":{"txSignature":"…","msg":"…"}}}`. |
| `simulation` | The saved `simulateBundle` JSON-RPC response, or its inner object with `summary` and `transactionResults`. |

Imports use the recorded evidence and local catalogs. Keep each file scoped to a
single bundle and review captured provider messages before sharing them.

A Searcher `Accepted` event means the bundle was forwarded. `Processed` and
`Finalized` provide separate commitment evidence. A failed simulation explains
execution against the simulated bank. A summary-only failure can identify the
signature and provider error. Per-transaction structured errors and logs can
support a program diagnosis. Logs or other transaction context are needed to
identify the program behind a custom code.

Status emits `solwhy.jito.status.v1` with independent `inflight` and `landed`
observations. If one endpoint errors, the other observation still appears in the
report. Import emits `solwhy.jito.evidence.report.v1`.

Both commands emit JSON. Exit `0` means solwhy produced a report, including
reports for failed bundles. Exit `2` means the command could not produce a
report. Pass `--json` to emit CLI errors as `solwhy.error.v1` on stdout.

[Jito status API documentation](https://docs.jito.wtf/lowlatencytxnsend/#getinflightbundlestatuses) · [Searcher event protocol](https://github.com/jito-labs/mev-protos/blob/master/bundle.proto)
