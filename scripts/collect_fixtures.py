#!/usr/bin/env python3
"""Collect real failed mainnet transactions as offline test fixtures.

Usage: python3 scripts/collect_fixtures.py [--rpc URL] [--per-error N] [--limit N]

For each watched program it pulls recent signatures, keeps the failed ones,
groups them by error shape, and stores up to N raw `getTransaction` responses
per (program, error) under tests/fixtures/raw/. Existing files are kept.
Stdlib only. The RPC URL is never written to disk.
"""
import argparse
import json
import os
import re
import sys
import time
import urllib.request

PROGRAMS = {
    "jupiter-v6": "JUP6LkbZbjS1jKKwapdHNy74zcZ3tLUZoi5QNyVTaV4",
    "raydium-amm-v4": "675kPX9MHTjS2zt1qfr1NYHuzeLXfQM9H24wFSUt1Mp8",
    "raydium-clmm": "CAMMCzo5YL8w4VFF8KVHrK22GGUsp5VTaW7grrKgrWqK",
    "raydium-cpmm": "CPMMoo8L3F4NbTegBCKVNunggL7H1ZpdTHKxQB5qKP1C",
    "orca-whirlpool": "whirLbMiicVdio4qvUfM5KAg6Ct8VwpYzGff3uctyCc",
    "meteora-dlmm": "LBUZKhRxPF3XUpBCjp4YzTKgLccjZhTSDM9YN1aBxo",
    "pump-fun": "6EF8rrecthR5Dkzon8Nwu78hRvfCKubJ14M5uBEwF6P",
    "pump-amm": "pAMMBay6oceH9fJKBRHGP5D4bD4sWpmSwMn52FMfXEA",
    "kamino-lend": "KLend2g3cP87fffoy8q1mQqGKjrxjC8boSyAYavgmjD",
    "drift-v2": "dRiftyHA39MWEi3m9aunc5MzRF1JYuBsbn6VPcn33UH",
    "marginfi-v2": "MFv2hWf31Z9kbCa1snEPYctwafyhdvnV7FZnsebVacA",
    "spl-token": "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA",
    "token-2022": "TokenzQdBNbLqP5VEhdkAS6EPFLC1PHnBqCXEpPxuEb",
    "system": "11111111111111111111111111111111",
}

FIX_DIR = os.path.join(os.path.dirname(__file__), "..", "tests", "fixtures", "raw")


def rpc(url, method, params, retries=6):
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).encode()
    for attempt in range(retries):
        req = urllib.request.Request(url, body, {"content-type": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                out = json.load(r)
            if "error" in out:
                raise RuntimeError(out["error"])
            return out["result"]
        except Exception as e:  # noqa: BLE001 - retry any transport/RPC error
            wait = min(30, 2 ** (attempt + 1))
            print(f"  {method} failed ({type(e).__name__}); retry in {wait}s", file=sys.stderr)
            time.sleep(wait)
    raise RuntimeError(f"{method} failed after {retries} attempts")


def err_key(err):
    # Bucket by error shape, ignoring the instruction index.
    s = json.dumps(err, sort_keys=True)
    return re.sub(r"\[\d+, ", "[_, ", s)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--rpc", default=os.environ.get("SOLANA_RPC_URL", "https://api.mainnet-beta.solana.com"))
    ap.add_argument("--per-error", type=int, default=2)
    ap.add_argument("--limit", type=int, default=400)
    a = ap.parse_args()
    os.makedirs(FIX_DIR, exist_ok=True)
    saved = 0
    for name, pid in PROGRAMS.items():
        print(f"{name}: scanning {a.limit} signatures", file=sys.stderr)
        try:
            sigs = rpc(a.rpc, "getSignaturesForAddress", [pid, {"limit": a.limit}])
        except RuntimeError as e:
            print(f"  skip program {name}: {e}", file=sys.stderr)
            continue
        buckets = {}
        for s in sigs:
            if s.get("err"):
                buckets.setdefault(err_key(s["err"]), []).append(s["signature"])
        for key, group in buckets.items():
            for sig in group[: a.per_error]:
                path = os.path.join(FIX_DIR, f"{sig}.json")
                if os.path.exists(path):
                    continue
                try:
                    tx = rpc(a.rpc, "getTransaction", [sig, {"encoding": "json", "maxSupportedTransactionVersion": 1, "commitment": "confirmed"}])
                except RuntimeError as e:
                    print(f"  skip {sig[:12]}…: {e}", file=sys.stderr)
                    continue
                if tx is None:
                    continue
                with open(path, "w") as f:
                    json.dump({"source": name, "signature": sig, "getTransaction": tx}, f, indent=1)
                saved += 1
                print(f"  saved {key} {sig[:12]}…", file=sys.stderr)
                time.sleep(1.2)
        time.sleep(0.5)
    print(f"saved {saved} new fixtures", file=sys.stderr)


if __name__ == "__main__":
    main()
