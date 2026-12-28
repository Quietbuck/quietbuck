//! Blocks and the signatures under them.
//!
//! A block is final when more than two thirds of the validators have signed
//! it, and it names the block before it. So whoever has the genesis file can
//! follow the chain from its first block and needs to believe nobody on the way.

use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use solana_pubkey::Pubkey;
use solana_signature::Signature;
use solana_transaction_error::TransactionError;
use std::collections::BTreeSet;

pub type Hash = [u8; 32];

/// What the chain began with. Its hash is the name of the chain.
#[derive(Clone, Serialize, Deserialize)]
pub struct Genesis {
    pub name: String,
    pub created_ms: u64,
    pub validators: Vec<String>,
    pub issued_to: String,
    pub issued_lamports: u64,
}

impl Genesis {
    pub fn chain_id(&self) -> Hash {
        blake3::derive_key("quietbuck v0.1 genesis", &plain(self))
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Outcome {
    pub ok: bool,
    pub error: Option<String>,
    pub failure: Option<TransactionError>,
    pub fee: u64,
    pub compute_units: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Block {
    pub height: u64,
    pub prev_hash: Hash,
    pub timestamp_ms: u64,
    pub proposer: Hash,
    /// All accounts after this block, as one hash.
    pub state_hash: Hash,
    /// All private notes after this block, as one hash.
    pub note_root: Hash,
    /// Set when this block changes who signs the blocks after it.
    pub next_validators: Option<Vec<Hash>>,
    pub txs: Vec<Vec<u8>>,
    pub outcomes: Vec<Outcome>,
    pub signature: Vec<u8>,
}

/// The signatures that made a block final: who, and what they signed.
#[derive(Clone, Serialize, Deserialize)]
pub struct Commit {
    pub height: u64,
    pub round: u32,
    pub block: Hash,
    pub signatures: Vec<(u8, Vec<u8>)>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Finalized {
    pub block: Block,
    pub commit: Commit,
}

fn plain<T: Serialize>(t: &T) -> Vec<u8> {
    bincode::serialize(t).expect("plain data")
}

impl Block {
    /// Covers everything in the block but the proposer's signature.
    pub fn hash(&self) -> Hash {
        let mut h = blake3::Hasher::new_derive_key("quietbuck v0.4 block contents");
        h.update(&self.timestamp_ms.to_le_bytes()).update(&self.proposer).update(&self.state_hash).update(&self.note_root);
        match &self.next_validators {
            None => h.update(&[0]),
            Some(keys) => {
                h.update(&[1]).update(&(keys.len() as u64).to_le_bytes());
                keys.iter().fold(&mut h, |h, k| h.update(k))
            }
        };
        h.update(&(self.txs.len() as u64).to_le_bytes());
        for tx in &self.txs {
            h.update(blake3::hash(tx).as_bytes());
        }
        h.update(&(self.outcomes.len() as u64).to_le_bytes());
        for o in &self.outcomes {
            h.update(blake3::hash(&plain(o)).as_bytes());
        }
        let contents = h.finalize();
        let mut h = blake3::Hasher::new_derive_key("quietbuck v0.4 block");
        h.update(&self.height.to_le_bytes()).update(&self.prev_hash).update(contents.as_bytes());
        *h.finalize().as_bytes()
    }
}

/// What a validator signs to make a block final.
fn vote(chain: &Hash, height: u64, round: u32, block: &Hash) -> Hash {
    let mut h = blake3::Hasher::new_derive_key("quietbuck v0.2 consensus vote");
    h.update(chain).update(&[1]).update(&height.to_le_bytes()).update(&round.to_le_bytes()).update(&[1]).update(block);
    *h.finalize().as_bytes()
}

/// How far the chain has been followed, and who signs the next block.
pub struct Chain {
    pub id: Hash,
    pub height: u64,
    pub hash: Hash,
    pub validators: Vec<Pubkey>,
}

impl Chain {
    pub fn new(genesis: &Genesis) -> Result<Self> {
        let keys = genesis.validators.iter().map(|k| k.parse().ok().with_context(|| format!("{k} is not a key"))).collect::<Result<Vec<Pubkey>>>()?;
        possible(&keys)?;
        let id = genesis.chain_id();
        Ok(Chain { id, height: 0, hash: id, validators: keys })
    }

    /// More than two thirds.
    pub fn needed(&self) -> usize {
        self.validators.len() * 2 / 3 + 1
    }

    /// Take the next block, if it is the next one and enough validators have
    /// signed it. Returns how many did.
    pub fn accept(&mut self, f: &Finalized) -> Result<usize> {
        let (b, c) = (&f.block, &f.commit);
        ensure!(b.height == self.height + 1, "block {} was expected, and block {} came", self.height + 1, b.height);
        ensure!(b.prev_hash == self.hash, "block {} does not follow the block before it", b.height);
        let hash = b.hash();
        ensure!(c.height == b.height && c.block == hash, "the signatures are not about block {}", b.height);
        let signed = vote(&self.id, c.height, c.round, &hash);
        let mut who = BTreeSet::new();
        for (i, signature) in &c.signatures {
            let key = self.validators.get(*i as usize).with_context(|| format!("block {} is signed by nobody known", b.height))?;
            let holds = Signature::try_from(signature.as_slice()).is_ok_and(|s| s.verify(key.as_ref(), &signed));
            ensure!(holds && who.insert(*i), "a signature under block {} does not hold", b.height);
        }
        ensure!(who.len() >= self.needed(), "block {} has {} signatures and needs {}", b.height, who.len(), self.needed());
        if let Some(next) = &b.next_validators {
            let next: Vec<Pubkey> = next.iter().map(|k| Pubkey::new_from_array(*k)).collect();
            possible(&next)?;
            self.validators = next;
        }
        (self.height, self.hash) = (b.height, hash);
        Ok(who.len())
    }
}

fn possible(keys: &[Pubkey]) -> Result<()> {
    let different = keys.iter().collect::<BTreeSet<_>>().len() == keys.len();
    ensure!((1..=255).contains(&keys.len()) && different, "there cannot be such a set of validators");
    Ok(())
}
