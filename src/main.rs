//! Reads QuietBuck's ledger from its first block and checks it here.
//!
//!   quietbuck-verify                 the blocks and every private payment
//!   quietbuck-verify qbproof1...     and what this receipt proves
//!   quietbuck-verify qbview1...      and what this view key can read
//!
//! `--from URL` asks another node than https://quietbuck.xyz. The receipt or key
//! is only used on this computer and is sent nowhere.

use anyhow::{bail, ensure, Context, Result};
use quietbuck_verify::{
    chain::{Finalized, Genesis},
    coins,
    payment::Kind,
    reader::{Key, Seen},
    Ledger,
};
use std::{io::Read, time::Duration};

/// No answer is longer than this.
const LONGEST: u64 = 64 << 20;

fn fetch(from: &str, path: &str) -> Result<Vec<u8>> {
    let mut body = vec![];
    let answer = ureq::get(&format!("{from}{path}")).timeout(Duration::from_secs(60)).call().with_context(|| format!("{from} does not answer"))?;
    answer.into_reader().take(LONGEST).read_to_end(&mut body)?;
    Ok(body)
}

fn main() -> Result<()> {
    let (mut from, mut key) = ("https://quietbuck.xyz".to_string(), None);
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        match word.as_str() {
            "--from" => from = words.next().context("--from needs an address")?.trim_end_matches('/').to_string(),
            w if w.starts_with('-') => bail!("usage: quietbuck-verify [--from URL] [qbproof1... | qbview1...]"),
            w => ensure!(key.replace(Key::read(w)?).is_none(), "one receipt or key at a time"),
        }
    }
    let genesis: Genesis = serde_json::from_slice(&fetch(&from, "/v1/genesis")?).context("this is not the beginning of a chain")?;
    let mut ledger = Ledger::new(&genesis)?;
    let id: String = ledger.chain.id.iter().map(|b| format!("{b:02x}")).collect();
    println!("{} at {from}\nchain       {id}", genesis.name);

    let (mut receipt, mut lines, mut balance) = (None, vec![], 0);
    loop {
        let blocks: Vec<Finalized> = bincode::deserialize(&fetch(&from, &format!("/v1/sync?from={}&limit=256", ledger.chain.height + 1))?).context("these are not blocks")?;
        if blocks.is_empty() {
            break;
        }
        for f in &blocks {
            ledger.accept(f, |name, p| {
                match &key {
                    Some(Key::Receipt(r)) if r.signature == *name && receipt.is_none() => receipt = Some((f.block.height, r.open(p)?)),
                    Some(Key::View(v)) => {
                        let (seen, change) = v.open(p);
                        balance += change;
                        lines.extend(seen.into_iter().map(|s| (f.block.height, s)));
                    }
                    _ => {}
                }
                Ok(())
            })?;
        }
    }

    let c = &ledger.chain;
    println!("validators  {}, of which {} have to sign", c.validators.len(), c.needed());
    match ledger.fewest {
        None => println!("blocks      none yet"),
        Some(n) => println!("blocks      1 to {}, each with {n} or more valid signatures", c.height),
    }
    println!("private     {} payments, {} deposits and {} withdrawals", ledger.total(Kind::Private), ledger.total(Kind::Deposit), ledger.total(Kind::Withdrawal));
    if ledger.count.iter().sum::<u64>() > 0 {
        println!("            every zero-knowledge proof holds, and no note was spent twice");
    }
    println!("pool        {} QBUCK", coins(ledger.pool.holds.into()));

    match key {
        Some(Key::Receipt(_)) => {
            let (height, o) = receipt.context("NOT VALID: this chain has no payment that this receipt is about")?;
            println!("\nVALID       a payment in block {height}\namount      {} QBUCK\nto          {}\nmemo        {}", coins(o.amount.into()), o.to, o.memo);
        }
        Some(Key::View(v)) => {
            println!();
            for (height, s) in lines {
                let (what, o) = match s {
                    Seen::Received(o) => ("received", o),
                    Seen::Sent(o) => ("sent", o),
                };
                println!("block {height:<8} {what:<9} {:>18} QBUCK  {}", coins(o.amount.into()), o.memo);
            }
            println!("{}  {} QBUCK", if v.is_full() { "balance" } else { "received in total" }, coins(balance));
        }
        None => {}
    }
    Ok(())
}
