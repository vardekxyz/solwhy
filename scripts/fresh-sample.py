#!/usr/bin/env python3
"""Held-out accuracy check: explain the latest failed mainnet transactions.

For each program below, take up to 10 of its most recent failed transactions,
run `solwhy <sig> --json`, and tally which ones were explained (exit 10) and
which came back unknown (exit 11), grouped by the program that failed.

    python3 scripts/fresh-sample.py target/release/solwhy [--rpc URL] [--out rows.json]

Uses the public mainnet RPC by default and sleeps between calls to stay under
its rate limit. Results change with whatever is failing on chain right now.
"""

import argparse
import collections
import json
import subprocess
import time
import urllib.request

PROGRAMS = {
    "jupiter-v6": "JUP6LkbZbjS1jKKwapdHNy74zcZ3tLUZoi5QNyVTaV4",
    "pump-fun": "6EF8rrecthR5Dkzon8Nwu78hRvfCKubJ14M5uBEwF6P",
    "pump-amm": "pAMMBay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA",
    "raydium-amm-v4": "675kPX9MHTjS2zt1qfr1NYHuzeLXfQM9H24wFSUt1Mp8",
    "raydium-clmm": "CAMMCzo5YL8w4VFF8KVHrK22GGUsp5VTaW7grrKgrWqK",
    "meteora-dlmm": "LBUZKhRxPF3XUpBCjp4YzTKgLccjZhTSDM9YuVaPwxo",
    "orca-whirlpool": "whirLbMiicVdio4qvUfM5KAg6Ct8VwpYzGff3uctyCc",
    "spl-token": "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA",
}


def rpc(url, method, params):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    for attempt in range(5):
        try:
            req = urllib.request.Request(url, body, {"Content-Type": "application/json"})
            return json.load(urllib.request.urlopen(req, timeout=30))["result"]
        except Exception:
            time.sleep(3 * (attempt + 1))
    return []


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("binary")
    ap.add_argument("--rpc", default="https://api.mainnet-beta.solana.com")
    ap.add_argument("--per-program", type=int, default=10)
    ap.add_argument("--out")
    a = ap.parse_args()

    rows = []
    for label, pid in PROGRAMS.items():
        sigs = [
            s["signature"]
            for s in rpc(a.rpc, "getSignaturesForAddress", [pid, {"limit": 1000}])
            if s.get("err")
        ][: a.per_program]
        for sig in sigs:
            r = subprocess.run(
                [a.binary, sig, "--json", "--rpc", a.rpc],
                capture_output=True, text=True, timeout=120,
            )
            try:
                f = json.loads(r.stdout).get("failure") or {}
            except ValueError:
                f = {}
            origin = f.get("origin") or {}
            rows.append({
                "sampled_from": label,
                "signature": sig,
                "exit": r.returncode,
                "class": f.get("class"),
                "error": (f.get("error") or {}).get("name"),
                "origin": origin.get("id"),
                "origin_name": origin.get("name"),
            })
            time.sleep(1.2)

    if a.out:
        with open(a.out, "w") as fh:
            json.dump(rows, fh, indent=1)
    explained = [r for r in rows if r["exit"] == 10]
    unknown = [r for r in rows if r["exit"] == 11]
    print(f"{len(rows)} failures: {len(explained)} explained, {len(unknown)} unknown, "
          f"{len(rows) - len(explained) - len(unknown)} other")
    for (name, err, cls), n in collections.Counter(
        (r["origin_name"], r["error"], r["class"]) for r in explained
    ).most_common():
        print(f"  {n:3}  {name}: {err} ({cls})")
    print(f"unknown: {len({r['origin'] for r in unknown})} distinct failing programs, "
          f"{sum(1 for r in unknown if r['origin_name'])} of them named in a catalog")


if __name__ == "__main__":
    main()
