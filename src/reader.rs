//! What a receipt or a view key can open. Neither can spend anything, and
//! neither leaves this computer.

use crate::payment::{Action, Kind, Payment};
use anyhow::{bail, ensure, Context, Result};
use bech32::{Bech32m, Hrp};
use orchard::{
    keys::{IncomingViewingKey, OutgoingViewingKey, PreparedIncomingViewingKey},
    note_encryption::IronwoodDomain,
    Address, Note,
};
use zcash_note_encryption::{try_note_decryption, try_output_recovery_with_ock, Domain, EphemeralKeyBytes, OutgoingCipherKey};

/// `qbproof1…`: opens one note of one payment.
pub struct Receipt {
    pub signature: [u8; 64],
    note: u8,
    key: [u8; 32],
}

/// `qbview1…`: opens what one wallet has received or, with the full key, also
/// what it has sent.
pub struct ViewKey {
    incoming: PreparedIncomingViewingKey,
    /// For change that a wallet pays back to itself, and for what it sends.
    full: Option<(PreparedIncomingViewingKey, OutgoingViewingKey)>,
}

pub enum Key {
    Receipt(Receipt),
    View(ViewKey),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Opened {
    pub amount: u64,
    pub to: String,
    pub memo: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Seen {
    Received(Opened),
    Sent(Opened),
}

impl Key {
    pub fn read(text: &str) -> Result<Self> {
        let text: String = text.split_whitespace().collect();
        ensure!(text.starts_with("qbproof1") || text.starts_with("qbview1"), "this is neither a receipt (qbproof1…) nor a view key (qbview1…)");
        let (kind, data) = bech32::decode(&text).ok().context("this is incomplete, or a character in it is wrong")?;
        match (kind.as_str(), data.len(), data.first()) {
            ("qbproof", 97, _) => Ok(Key::Receipt(Receipt { signature: data[..64].try_into()?, note: data[64], key: data[65..].try_into()? })),
            ("qbview", 65, Some(1)) => Ok(Key::View(ViewKey { incoming: incoming(&data[1..])?, full: None })),
            ("qbview", 161, Some(2)) => {
                let outgoing = OutgoingViewingKey::from(<[u8; 32]>::try_from(&data[129..])?);
                Ok(Key::View(ViewKey { incoming: incoming(&data[1..65])?, full: Some((incoming(&data[65..129])?, outgoing)) }))
            }
            _ => bail!("this is of a length that no receipt or view key has"),
        }
    }
}

fn incoming(b: &[u8]) -> Result<PreparedIncomingViewingKey> {
    let key: Option<IncomingViewingKey> = IncomingViewingKey::from_bytes(b.try_into()?).into();
    Ok(PreparedIncomingViewingKey::new(&key.context("this view key cannot be")?))
}

fn opened((note, to, memo): (Note, Address, [u8; 512])) -> Opened {
    let end = memo.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    let memo = if memo[0] == 0xF6 { String::new() } else { String::from_utf8_lossy(&memo[..end]).into_owned() };
    let to = bech32::encode::<Bech32m>(Hrp::parse("qb").expect("fixed"), &to.to_raw_address_bytes()).expect("short");
    Opened { amount: note.value().inner(), to, memo }
}

/// Open what the sender wrote for themselves. It only opens if the note is the
/// one that the ledger has committed to, with this amount and this receiver.
fn by_sender(a: &Action, key: &OutgoingCipherKey) -> Option<(Note, Address, [u8; 512])> {
    try_output_recovery_with_ock(&IronwoodDomain::for_action(a), key, a, &a.encrypted_note().out_ciphertext)
}

impl Receipt {
    pub fn open(&self, p: &Payment) -> Result<Opened> {
        ensure!(p.kind == Kind::Private, "this receipt is about something else than a private payment");
        let a = p.actions().nth(self.note as usize).context("this payment has no such note")?;
        by_sender(a, &OutgoingCipherKey(self.key)).map(opened).context("this receipt does not open the payment that it names")
    }
}

impl ViewKey {
    pub fn is_full(&self) -> bool {
        self.full.is_some()
    }

    /// What this key can see in a payment, and by how much the balance of its
    /// owner has changed. A key that only sees what comes in counts just that.
    pub fn open(&self, p: &Payment) -> (Vec<Seen>, i128) {
        let (mut seen, mut change, mut ours) = (vec![], 0, false);
        for a in p.actions() {
            let domain = IronwoodDomain::for_action(a);
            let sent = self.full.as_ref().and_then(|(_, key)| {
                let key = IronwoodDomain::derive_ock(key, a.cv_net(), &a.cmx().to_bytes(), &EphemeralKeyBytes(a.encrypted_note().epk_bytes));
                by_sender(a, &key).map(opened)
            });
            if let Some(o) = &sent {
                (change, ours) = (change - o.amount as i128, true);
            }
            if let Some(o) = try_note_decryption(&domain, &self.incoming, a).map(opened) {
                change += o.amount as i128;
                seen.push(Seen::Received(o));
            } else if self.full.as_ref().is_some_and(|(back, _)| try_note_decryption(&domain, back, a).is_some()) {
                ours = true;
            } else if let Some(o) = sent {
                seen.push(Seen::Sent(o));
            }
        }
        if ours {
            change -= if p.kind == Kind::Deposit { -(p.amount as i128) } else { p.amount as i128 + p.fee as i128 };
        }
        (seen, change)
    }
}
