# QuietBuck: check it yourself

[QuietBuck](https://quietbuck.xyz) is a chain with private payments. Its ledger is public, but the amounts and names in it are encrypted. This small program downloads that ledger and checks it on your own computer, so you do not have to take the word of our website.

## Run it

You need [Rust](https://rustup.rs) 1.89 or newer and a C compiler. The first build takes a few minutes.

```sh
git clone https://github.com/Quietbuck/quietbuck
cd quietbuck

cargo run --release                  # the whole ledger
cargo run --release -- qbproof1...   # and what a payment receipt proves
cargo run --release -- qbview1...    # and what a view key can read
```

To try it, take a payment of ours, and the view key of the wallet that made it. The wallet is only there for this.

```sh
cargo run --release -- qbproof1zm8skjw4x2nus24jhtf8c5q0yw4pkua9mffxs0vffjcy3e9r56xa3ftzuee8787vatksfj400atvxj2awnwr4anqfx745d0kekjsqrqqmcyzy2vn00tk3ss0zjcfxdk30dftjrnf29axg43zta0yxs3pz49sm8vazj
cargo run --release -- qbview1qfhcklzzzqak80l0xauxk3npa8maxjke4jxergrrc4j2w7kxtf825jzudpayvlmwrg7qyld0g5zxnqgulcslxanf0l0jh4v3r0pj7d39whn9qk4gkz9vddt6xu6wnh9wz7ha09gxn8n39dcfa77p4trvksda3f4f2ttd39ytywj85vvenhsj4q86u35z3s7hsze6wd8q2mgdgtug8zrzapjf2erkdhsp2j0et638v93csh3jm8zzx2ftxj0vv9n6ksnv7rc3
```

The receipt or view key stays on your computer. The program only asks the site for the blocks, always from the first one. It stops with an error, and with exit code 1, at the first thing that does not hold.

## What it checks

| | |
|---|---|
| **Blocks** | Each block names the one before it, back to the genesis file, and is signed by more than two thirds of the validators. |
| **Private payments** | Every zero-knowledge proof and every signature holds, for the token that the payment names. No note is spent twice, and only notes that exist are spent. |
| **The pools** | No more leaves a private pool than went in. QBUCK has one, and so has every other token that is paid with privately. |
| **Receipts** | The amount, the address and the memo are the ones that were encrypted in that payment. |
| **View keys** | What the key can read: payments received, and with a full key also those sent and the balance. |

The proofs are checked with [`orchard`](https://crates.io/crates/orchard), the library that Zcash uses. The rest is in [`src/`](src): [`chain.rs`](src/chain.rs) for blocks and signatures, [`payment.rs`](src/payment.rs) for private payments, and [`reader.rs`](src/reader.rs) for receipts and view keys.

`cargo test --release` runs it on a short recorded chain, and on copies of that chain with something changed in them.

## What it does not show

- **It does not run the public programs.** Public balances, and the hash of all accounts in each block, are what the validators signed. They are not worked out again here.
- **It does not look at Solana.** Whether the vault of the bridge holds as many tokens as there are coins has to be looked up there.
- **The genesis file comes from the site.** So compare the chain id that the program prints with this one of `quietbuck-1`: `7ca7de492014f3decb823c10233e4c4b7f71b996824f15bb48adb3c394fe4b4b`
- **It cannot see what was left out.** One operator runs all validators for now, and could leave out transactions or stop the network.
- **There has been no outside audit,** neither of this program nor of the chain.

This repository only has the checking program. The source of the chain, the wallet and the bridge is not in it.

## License

[Apache 2.0](LICENSE)
