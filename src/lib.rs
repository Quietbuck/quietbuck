//! Checks QuietBuck's public ledger, and what a receipt or a view key says
//! about it. `main.rs` fetches the blocks and prints what came out.

pub mod chain;
pub mod payment;
pub mod reader;

use anyhow::{ensure, Context, Result};
use chain::{Chain, Finalized, Genesis};
use payment::{Kind, Payment, Pool};
use solana_transaction::versioned::VersionedTransaction;

/// Everything that has been checked so far.
pub struct Ledger {
    pub chain: Chain,
    pub pool: Pool,
    /// Deposits, private payments and withdrawals.
    pub count: [u64; 3],
    /// The fewest signatures that a block had.
    pub fewest: Option<usize>,
}

impl Ledger {
    pub fn new(genesis: &Genesis) -> Result<Self> {
        Ok(Ledger { chain: Chain::new(genesis)?, pool: Pool::default(), count: [0; 3], fewest: None })
    }

    /// Check the next block and all private payments in it. `look` is shown
    /// each of them, with the signature that names its transaction.
    pub fn accept(&mut self, f: &Finalized, mut look: impl FnMut(&[u8; 64], &Payment) -> Result<()>) -> Result<()> {
        let signed = self.chain.accept(f)?;
        self.fewest = Some(self.fewest.map_or(signed, |n| n.min(signed)));
        let b = &f.block;
        ensure!(b.txs.len() == b.outcomes.len(), "block {} does not say how each transaction went", b.height);
        // One that has failed has changed nothing.
        for (raw, _) in b.txs.iter().zip(&b.outcomes).filter(|(_, o)| o.ok) {
            let tx: VersionedTransaction = bincode::deserialize(raw).with_context(|| format!("a transaction in block {}", b.height))?;
            let name = tx.signatures.first().context("a transaction without a signature")?;
            for p in payment::payments(&tx).with_context(|| format!("block {}", b.height))? {
                self.pool.accept(&p, &self.chain.id).with_context(|| format!("block {}", b.height))?;
                self.count[p.kind as usize] += 1;
                look(name.as_array(), &p)?;
            }
        }
        // The validators have signed the same notes that came out here.
        ensure!(b.note_root == self.pool.root(), "block {} names other notes than there are", b.height);
        Ok(())
    }

    pub fn total(&self, kind: Kind) -> u64 {
        self.count[kind as usize]
    }
}

/// In QBUCK, which has nine places after the point.
pub fn coins(units: i128) -> String {
    let (sign, n) = (if units < 0 { "-" } else { "" }, units.unsigned_abs());
    let text = format!("{sign}{}.{:09}", n / 1_000_000_000, n % 1_000_000_000);
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}
