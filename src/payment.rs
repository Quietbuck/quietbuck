//! Private payments: how they are written, and what makes one valid.

use anyhow::{bail, ensure, Context, Result};
use incrementalmerkletree::frontier::CommitmentTree;
use nonempty::NonEmpty;
use orchard::{
    bundle::{Authorized, BundleVersion, TxVersion},
    circuit::VerifyingKey,
    note::{ExtractedNoteCommitment, Nullifier, TransmittedNoteCiphertext},
    primitives::redpallas::{Binding, Signature, SpendAuth, VerificationKey},
    tree::MerkleHashOrchard,
    value::ValueCommitment,
    Anchor, Bundle, Proof,
};
use solana_pubkey::Pubkey;
use solana_transaction::versioned::VersionedTransaction;
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    sync::OnceLock,
};
use zcash_note_encryption::note_bytes::NoteBytes;

pub type Action = orchard::Action<Signature<SpendAuth>>;

const VERSION: BundleVersion = BundleVersion::ironwood_v3();
/// Every payment pays this much for each of its notes, so that the fee says
/// nothing about who it is from.
const FEE: u64 = 10_000;
/// A proof speaks of the notes as they were after one of the last so many payments.
const RECENT: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// From a public account into the private pool. The amount is public.
    Deposit = 0,
    /// From one private wallet to another.
    Private = 1,
    /// Out of the pool to a public account. The amount is public.
    Withdrawal = 2,
}

pub struct Payment {
    pub kind: Kind,
    pub amount: u64,
    pub fee: u64,
    /// The mint of the token that was paid with; `None` for QBUCK. Payments
    /// with a token have no fee: that is paid by one in QBUCK beside it.
    pub token: Option<[u8; 32]>,
    /// The public account of a deposit or withdrawal.
    account: [u8; 32],
    /// The hash of all of its bytes.
    call: [u8; 32],
    bundle: Bundle<Authorized, i64>,
}

/// The program that private payments are instructions to.
fn program() -> Pubkey {
    let mut key = [0; 32];
    key[..17].copy_from_slice(b"quietbuck:program");
    key[31] = 1;
    Pubkey::new_from_array(key)
}

/// The private payments in a transaction, in their order.
pub fn payments(tx: &VersionedTransaction) -> Result<Vec<Payment>> {
    let keys = tx.message.static_account_keys();
    let ours = |i: u8| keys.get(i as usize) == Some(&program());
    // Whoever begins the pool of a token pays nothing with that.
    let begins = |data: &[u8]| data.len() == 34 && data[..2] == [3, 1];
    tx.message.instructions().iter().filter(|ix| ours(ix.program_id_index) && !begins(&ix.data)).map(|ix| {
        let mut p = Payment::read(&ix.data)?;
        if p.kind != Kind::Private {
            // For a token it is the last account but one, before its owner.
            let at = if p.token.is_none() { Some(2) } else { ix.accounts.len().checked_sub(2) };
            let at = *at.and_then(|at| ix.accounts.get(at)).context("a payment without its account")? as usize;
            p.account = keys.get(at).context("the account of a payment is in a lookup table, and is only known to who runs the chain")?.to_bytes();
        }
        Ok(p)
    }).collect()
}

fn take<const N: usize>(from: &mut &[u8]) -> Result<[u8; N]> {
    let (a, rest) = from.split_first_chunk::<N>().context("a payment is cut off")?;
    *from = rest;
    Ok(*a)
}

fn number<T>(value: impl Into<Option<T>>) -> Result<T> {
    value.into().context("a payment has a number in it that cannot be")
}

impl Payment {
    fn read(mut data: &[u8]) -> Result<Self> {
        let call = *blake3::hash(data).as_bytes();
        let r = &mut data;
        let token = match take::<2>(r)? {
            [1, 1] => None,
            [2, 1] => Some(take::<32>(r)?),
            _ => bail!("a payment of a form that this program does not know. Get the newest version of it: git pull"),
        };
        let kind = match take::<1>(r)? {
            [0] => Kind::Deposit,
            [1] => Kind::Private,
            [2] => Kind::Withdrawal,
            _ => bail!("a payment of an unknown kind"),
        };
        let (amount, fee) = (u64::from_le_bytes(take(r)?), u64::from_le_bytes(take(r)?));
        // What leaves the pool. The proof is checked against this number, so
        // nobody takes out more than the notes that are spent.
        let leaves = match kind {
            Kind::Deposit => -(amount as i128),
            _ => amount as i128 + fee as i128,
        };
        ensure!((kind == Kind::Private) == (amount == 0), "a payment whose amount does not fit its kind");
        let anchor: Anchor = number(Anchor::from_bytes(take(r)?))?;
        let [n] = take::<1>(r)?;
        ensure!((2..=8).contains(&n), "a payment with {n} notes");
        ensure!(fee == if kind == Kind::Deposit || token.is_some() { 0 } else { FEE * n as u64 }, "a payment with another fee than all others");
        let mut actions = vec![];
        for _ in 0..n {
            let spent = number(Nullifier::from_bytes(&take(r)?))?;
            let key = VerificationKey::<SpendAuth>::try_from(take::<32>(r)?).ok().context("a payment with a key that cannot be")?;
            let note = number(ExtractedNoteCommitment::from_bytes(&take(r)?))?;
            let value = number(ValueCommitment::from_bytes(&take(r)?))?;
            let text = TransmittedNoteCiphertext {
                epk_bytes: take(r)?,
                enc_ciphertext: number(NoteBytes::from_slice(&take::<580>(r)?))?,
                out_ciphertext: take::<80>(r)?,
            };
            let signature = Signature::<SpendAuth>::from(take::<64>(r)?);
            actions.push(Action::from_parts(spent, key, note, text, value, signature).ok().context("a payment that cannot be")?);
        }
        let binding = Signature::<Binding>::from(take::<64>(r)?);
        let bundle = Bundle::try_from_parts(
            NonEmpty::from_vec(actions).expect("at least two"),
            VERSION.default_flags(),
            number(i64::try_from(leaves).ok())?,
            anchor,
            Authorized::from_parts(Proof::new(r.to_vec()), binding),
            VERSION,
        );
        Ok(Payment { kind, amount, fee, token, account: [0; 32], call, bundle: bundle.ok().context("a proof of a length that cannot be")? })
    }

    pub fn actions(&self) -> impl ExactSizeIterator<Item = &Action> {
        self.bundle.actions().iter()
    }

    /// What all signatures in the payment are about.
    fn signed(&self, chain: &[u8; 32]) -> [u8; 32] {
        let effects: [u8; 32] = self.bundle.commitment(TxVersion::V6).expect("one version").into();
        let mut h = blake3::Hasher::new_derive_key(match self.token {
            None => "quietbuck v0.1 shielded transaction sighash",
            Some(_) => "quietbuck v0.6 shielded token transaction sighash",
        });
        if let Some(mint) = &self.token {
            h.update(mint);
        }
        h.update(chain).update(&[self.kind as u8]).update(&self.account).update(&self.amount.to_le_bytes()).update(&self.fee.to_le_bytes());
        h.update(&self.bundle.anchor().to_bytes()).update(&effects);
        *h.finalize().as_bytes()
    }

    /// The owner of each note has signed, the amounts add up, and the
    /// zero-knowledge proof holds: the notes exist and belong to who spends
    /// them. None of it says who that is, or how much was paid.
    pub fn check(&self, chain: &[u8; 32]) -> Result<()> {
        static KEY: OnceLock<VerifyingKey> = OnceLock::new();
        let signed = self.signed(chain);
        for a in self.actions() {
            ensure!(a.rk().verify(&signed, a.authorization()).is_ok(), "a note is spent without the signature of its owner");
        }
        let binding = self.bundle.authorization().binding_signature();
        ensure!(self.bundle.binding_validating_key().verify(&signed, binding).is_ok(), "the amounts do not add up");
        let key = KEY.get_or_init(|| VerifyingKey::build(VERSION.circuit_version()));
        ensure!(self.bundle.verify_proof(key).is_ok(), "the zero-knowledge proof does not hold");
        Ok(())
    }
}

/// All private notes there ever were in one currency, as a tree of hashes.
pub struct Pool {
    tree: CommitmentTree<MerkleHashOrchard, 32>,
    roots: VecDeque<[u8; 32]>,
    /// What has been paid in and not out again.
    pub holds: u64,
}

impl Default for Pool {
    fn default() -> Self {
        let tree = CommitmentTree::<MerkleHashOrchard, 32>::empty();
        Pool { roots: [tree.root().to_bytes()].into(), tree, holds: 0 }
    }
}

impl Pool {
    fn root(&self) -> [u8; 32] {
        *self.roots.back().expect("never empty")
    }

    fn accept(&mut self, p: &Payment, spent: &mut HashSet<[u8; 32]>) -> Result<()> {
        ensure!(self.roots.contains(&p.bundle.anchor().to_bytes()), "a proof about notes that this chain does not have");
        for a in p.actions() {
            ensure!(spent.insert(a.nullifier().to_bytes()), "a note is spent a second time");
            ensure!(self.tree.append(MerkleHashOrchard::from_cmx(a.cmx())).is_ok(), "there is no room for another note");
        }
        self.roots.push_back(self.tree.root().to_bytes());
        if self.roots.len() > RECENT {
            self.roots.pop_front();
        }
        self.holds = match p.kind {
            Kind::Deposit => self.holds.checked_add(p.amount),
            _ => p.amount.checked_add(p.fee).and_then(|out| self.holds.checked_sub(out)),
        }
        .context("more was taken out of the pool than was paid in")?;
        Ok(())
    }
}

/// The pool of QBUCK, and one for each token: nobody can turn one into another.
#[derive(Default)]
pub struct Pools {
    pub coin: Pool,
    pub tokens: BTreeMap<[u8; 32], Pool>,
    /// The marks of spent notes, of all pools together.
    spent: HashSet<[u8; 32]>,
    /// All payments with tokens so far, as one hash.
    told: [u8; 32],
}

impl Pools {
    /// What the validators sign of all notes there are.
    pub fn root(&self) -> [u8; 32] {
        if self.tokens.is_empty() {
            return self.coin.root();
        }
        blake3::derive_key("quietbuck v0.6 notes of coin and tokens", &[self.coin.root(), self.told].concat())
    }

    /// Check a payment against all that came before it, and take it in.
    pub fn accept(&mut self, p: &Payment, chain: &[u8; 32]) -> Result<()> {
        p.check(chain)?;
        let Some(mint) = p.token else { return self.coin.accept(p, &mut self.spent) };
        self.tokens.entry(mint).or_default().accept(p, &mut self.spent)?;
        let mut h = blake3::Hasher::new_derive_key("quietbuck v0.6 token notes");
        h.update(&self.told).update(&p.call);
        self.told = *h.finalize().as_bytes();
        Ok(())
    }
}
