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
    amount,
    payment::Kind,
    reader::{Key, Seen},
    Ledger,
};
use serde_json::Value;
use solana_pubkey::Pubkey;
use solana_signature::Signature;
use std::{collections::BTreeMap, io::Read, time::Duration};

/// No answer is longer than this.
const LONGEST: u64 = 64 << 20;

fn fetch(from: &str, path: &str) -> Result<Vec<u8>> {
    let mut body = vec![];
    let answer = ureq::get(&format!("{from}{path}")).timeout(Duration::from_secs(60)).call().with_context(|| format!("{from} does not answer"))?;
    answer.into_reader().take(LONGEST).read_to_end(&mut body)?;
    Ok(body)
}

/// An amount as people write it. How many places a token has is not in what is
/// read here, so that is asked of the site, about a payment with the token.
#[derive(Default)]
struct Units {
    from: String,
    /// One transaction with each token.
    paid: BTreeMap<[u8; 32], String>,
    known: BTreeMap<[u8; 32], usize>,
}

impl Units {
    fn text(&mut self, units: i128, token: Option<[u8; 32]>) -> Result<String> {
        let Some(mint) = token else { return Ok(format!("{} QBUCK", amount(units, 9))) };
        let name = Pubkey::new_from_array(mint).to_string();
        if !self.known.contains_key(&mint) {
            let said: Value = serde_json::from_slice(&fetch(&self.from, &format!("/v1/tx/{}", self.paid[&mint]))?)?;
            let calls = said["tx"]["shielded"].as_array().into_iter().flatten();
            let places = calls.filter(|c| c["token"]["mint"] == name.as_str()).find_map(|c| c["token"]["decimals"].as_u64());
            self.known.insert(mint, places.filter(|p| *p < 256).context("the site does not say how this token is divided")? as usize);
        }
        Ok(format!("{} of token {name}", amount(units, self.known[&mint])))
    }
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
    let mut units = Units { from: from.clone(), ..Units::default() };
    let id: String = ledger.chain.id.iter().map(|b| format!("{b:02x}")).collect();
    println!("{} at {from}\nchain       {id}", genesis.name);

    let (mut receipt, mut lines, mut balances) = (None, vec![], BTreeMap::from([(None, 0)]));
    loop {
        let blocks: Vec<Finalized> = bincode::deserialize(&fetch(&from, &format!("/v1/sync?from={}&limit=256", ledger.chain.height + 1))?).context("these are not blocks")?;
        if blocks.is_empty() {
            break;
        }
        for f in &blocks {
            ledger.accept(f, |name, p| {
                if let Some(mint) = p.token {
                    units.paid.entry(mint).or_insert_with(|| Signature::from(*name).to_string());
                }
                match &key {
                    // The payment for the fee of a token is not what it is about.
                    Some(Key::Receipt(r)) if r.signature == *name && receipt.is_none() => receipt = r.open(p).ok().map(|o| (f.block.height, p.token, o)),
                    Some(Key::View(v)) => {
                        let (seen, change) = v.open(p);
                        if change != 0 {
                            *balances.entry(p.token).or_insert(0) += change;
                        }
                        lines.extend(seen.into_iter().map(|s| (f.block.height, p.token, s)));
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
    println!("pool        {}", units.text(ledger.pools.coin.holds.into(), None)?);
    for (mint, pool) in &ledger.pools.tokens {
        println!("            {}", units.text(pool.holds.into(), Some(*mint))?);
    }

    match key {
        Some(Key::Receipt(_)) => {
            let (height, token, o) = receipt.context("NOT VALID: this chain has no payment that this receipt is about")?;
            println!("\nVALID       a payment in block {height}\namount      {}\nto          {}\nmemo        {}", units.text(o.amount.into(), token)?, o.to, o.memo);
        }
        Some(Key::View(v)) => {
            println!();
            for (height, token, s) in lines {
                let (what, o) = match s {
                    Seen::Received(o) => ("received", o),
                    Seen::Sent(o) => ("sent", o),
                };
                println!("block {height:<8} {what:<9} {:>24}  {}", units.text(o.amount.into(), token)?, o.memo);
            }
            for (token, total) in balances {
                println!("{}  {}", if v.is_full() { "balance" } else { "received in total" }, units.text(total, token)?);
            }
        }
        None => {}
    }
    Ok(())
}
