//! A recorded chain is taken as it is, and in no other way.

use quietbuck_verify::{
    chain::{Block, Chain, Commit, Finalized, Genesis},
    payment::{payments, Kind, Payment, Pools},
    reader::{Key, Seen, ViewKey},
    Ledger,
};
use serde_json::Value;
use solana_keypair::Keypair;
use solana_signer::Signer;
use solana_transaction::versioned::VersionedTransaction;

fn recorded() -> (Value, Genesis, Vec<Finalized>) {
    let about: Value = serde_json::from_str(include_str!("ledger.json")).unwrap();
    let genesis = serde_json::from_value(about["genesis"].clone()).unwrap();
    (about, genesis, bincode::deserialize(include_bytes!("ledger.bin")).unwrap())
}

fn view(text: &Value) -> ViewKey {
    match Key::read(text.as_str().unwrap()).unwrap() {
        Key::View(v) => v,
        Key::Receipt(_) => panic!("not a view key"),
    }
}

fn why<T>(r: anyhow::Result<T>) -> String {
    r.err().map(|e| format!("{e:#}")).expect("it was taken")
}

/// The transactions that carry private payments, in their order.
fn transactions(blocks: &[Finalized]) -> Vec<VersionedTransaction> {
    let all = blocks.iter().flat_map(|f| f.block.txs.iter().zip(&f.block.outcomes)).filter(|(_, o)| o.ok);
    all.map(|(t, _)| bincode::deserialize(t).unwrap()).filter(|t| !payments(t).unwrap().is_empty()).collect()
}

#[test]
fn the_chain_the_receipt_and_the_keys() {
    let (about, genesis, blocks) = recorded();
    let wallets = about["wallets"].as_array().unwrap();
    let keys: Vec<(ViewKey, ViewKey)> = wallets.iter().map(|w| (view(&w["full"]), view(&w["incoming"]))).collect();
    let Key::Receipt(receipt) = Key::read(about["receipt"].as_str().unwrap()).unwrap() else { panic!("not a receipt") };
    let (mut ledger, mut balances, mut seen, mut proved) = (Ledger::new(&genesis).unwrap(), vec![0; keys.len()], vec![], vec![]);
    for f in &blocks {
        ledger.accept(f, |name, p| {
            for (i, (full, incoming)) in keys.iter().enumerate() {
                let (all, change) = full.open(p);
                balances[i] += change;
                let received = |all: Vec<Seen>| all.into_iter().filter(|s| matches!(s, Seen::Received(_))).collect::<Vec<_>>();
                seen.extend(all.iter().filter_map(|s| match s { Seen::Sent(o) => Some((i, o.amount, o.memo.clone())), _ => None }));
                assert_eq!(received(all), received(incoming.open(p).0), "both keys see the same coming in");
            }
            if *name == receipt.signature {
                proved.push(receipt.open(p)?);
            } else {
                assert!(receipt.open(p).is_err(), "the receipt opens another payment");
            }
            Ok(())
        }).unwrap();
    }
    assert_eq!((ledger.chain.height, ledger.count, ledger.pools.coin.holds), (blocks.len() as u64, [2, 3, 2], about["pool"].as_u64().unwrap()));
    assert_eq!(balances, wallets.iter().map(|w| w["balance"].as_i64().unwrap() as i128).collect::<Vec<_>>());
    assert_eq!((proved.len(), proved[0].amount, proved[0].memo.as_str()), (1, 12_500_000_000, "Invoice 2041"));
    assert!(seen.contains(&(0, 12_500_000_000, "Invoice 2041".into())));
}

/// The same with a token that somebody brought to the chain.
#[test]
fn a_token_has_a_pool_of_its_own() {
    let about: Value = serde_json::from_str(include_str!("tokens.json")).unwrap();
    let genesis: Genesis = serde_json::from_value(about["genesis"].clone()).unwrap();
    let blocks: Vec<Finalized> = bincode::deserialize(include_bytes!("tokens.bin")).unwrap();
    let mint: solana_pubkey::Pubkey = about["mint"].as_str().unwrap().parse().unwrap();
    let token = Some(mint.to_bytes());
    let (full, Key::Receipt(receipt)) = (view(&about["full"]), Key::read(about["receipt"].as_str().unwrap()).unwrap()) else { panic!("not a receipt") };
    let (mut ledger, mut coins, mut tokens, mut proved) = (Ledger::new(&genesis).unwrap(), 0, 0, vec![]);
    for f in &blocks {
        ledger.accept(f, |name, p| {
            *(if p.token == token { &mut tokens } else { &mut coins }) += full.open(p).1;
            proved.extend((*name == receipt.signature).then(|| receipt.open(p).ok()).flatten().map(|o| (p.token, o.amount, o.memo)));
            Ok(())
        }).unwrap();
    }
    assert_eq!((coins, tokens), (about["coins"].as_i64().unwrap() as i128, about["tokens"].as_i64().unwrap() as i128));
    assert_eq!(proved, [(token, 123_456_789, "for lunch".to_string())]);
    // 500.5 of it went in, and 24.456789 out again.
    assert_eq!((ledger.pools.tokens.len(), ledger.pools.tokens[&mint.to_bytes()].holds), (1, 476_043_211));
    assert_eq!(ledger.count, [4, 2, 2], "what pays the fee for a token is not counted");

    // A payment with this token holds for no other one, and its notes are not
    // to be found in another pool. The validators name all pools together.
    let (chain, all) = (genesis.chain_id(), transactions(&blocks));
    let paid = all.iter().find(|t| payments(t).unwrap().iter().any(|p| p.token.is_some() && p.kind == Kind::Private)).unwrap();
    let at = paid.message.instructions().iter().position(|i| i.data[0] == 2 && i.data.len() > 100).unwrap();
    let of = |t: &VersionedTransaction| payments(t).unwrap().into_iter().find(|p| p.token.is_some()).unwrap();
    of(paid).check(&chain).unwrap();
    let mut other = paid.clone();
    instruction(&mut other, at)[5] ^= 1;
    assert!(of(&other).check(&chain).is_err());
    let mut fewer = Pools::default();
    for p in all.iter().flat_map(|t| payments(t).unwrap()).filter(|p| p.token.is_none()) {
        fewer.accept(&p, &chain).unwrap();
    }
    assert_eq!(fewer.coin.holds, ledger.pools.coin.holds);
    assert_ne!(fewer.root(), ledger.pools.root());
    assert!(why(fewer.accept(&of(paid), &chain)).contains("notes that this chain does not have"));
}

#[test]
fn a_block_that_was_changed_is_refused() {
    let (_, genesis, blocks) = recorded();
    let refused = |change: &dyn Fn(&mut Finalized)| {
        let mut f = blocks[0].clone();
        change(&mut f);
        why(Chain::new(&genesis).unwrap().accept(&f))
    };
    let changes: [&dyn Fn(&mut Finalized); 7] = [
        &|f| f.block.txs[0][70] ^= 1,
        &|f| f.block.note_root[0] ^= 1,
        &|f| f.block.state_hash[0] ^= 1,
        &|f| f.block.timestamp_ms += 1,
        &|f| f.block.outcomes[0].ok ^= true,
        &|f| f.block.next_validators = Some(vec![[1; 32]]),
        &|f| f.commit.block[0] ^= 1,
    ];
    for change in changes {
        assert!(refused(change).contains("not about block 1"));
    }
    assert!(refused(&|f| f.commit.signatures.truncate(2)).contains("has 2 signatures and needs 3"));
    assert!(refused(&|f| f.commit.signatures[1] = f.commit.signatures[0].clone()).contains("does not hold"));
    assert!(refused(&|f| f.commit.signatures[0].1[5] ^= 1).contains("does not hold"));
    assert!(refused(&|f| f.commit.signatures[0].0 = 9).contains("nobody known"));
    assert!(refused(&|f| f.commit.round += 1).contains("does not hold"));

    let mut chain = Chain::new(&genesis).unwrap();
    assert!(why(chain.accept(&blocks[1])).contains("block 1 was expected"));
    chain.accept(&blocks[0]).unwrap();
    let mut other = genesis.clone();
    other.created_ms += 1;
    assert!(why(Chain::new(&other).unwrap().accept(&blocks[0])).contains("does not follow"));
}

#[test]
fn a_payment_that_was_changed_is_refused() {
    let (_, genesis, blocks) = recorded();
    let (chain, all) = (genesis.chain_id(), transactions(&blocks));
    let only = |t: &VersionedTransaction| -> anyhow::Result<Payment> { Ok(payments(t)?.remove(0)) };
    // Every payment holds on this chain and on no other.
    for t in &all {
        only(t).unwrap().check(&chain).unwrap();
        assert!(only(t).unwrap().check(&[7; 32]).is_err());
    }
    // A bit in each part of it: amount, fee, notes, what is written in them,
    // signatures, and the proof at its beginning, middle and end.
    for kind in [Kind::Deposit, Kind::Private, Kind::Withdrawal] {
        let t = all.iter().find(|t| only(t).unwrap().kind == kind).unwrap();
        let at = payments_at(t);
        let length = t.message.instructions()[at].data.len();
        for byte in [3, 11, 19, 60, 90, 130, 160, 190, 230, 800, 880, 930, length - 2_000, length - 700, length - 1] {
            let mut changed = t.clone();
            instruction(&mut changed, at)[byte] ^= 1;
            assert!(only(&changed).and_then(|p| p.check(&chain)).is_err(), "{kind:?}: byte {byte} was changed and nobody noticed");
        }
        let mut longer = t.clone();
        instruction(&mut longer, at).push(0);
        assert!(only(&longer).is_err());
    }

    let mut pool = Pools::default();
    let last = only(all.last().unwrap()).unwrap();
    assert!(why(pool.accept(&last, &chain)).contains("notes that this chain does not have"));
    for t in &all {
        pool.accept(&only(t).unwrap(), &chain).unwrap();
    }
    assert!(why(pool.accept(&last, &chain)).contains("spent a second time"));
}

fn payments_at(t: &VersionedTransaction) -> usize {
    t.message.instructions().iter().position(|i| i.data.len() > 1_000).unwrap()
}

fn instruction(t: &mut VersionedTransaction, at: usize) -> &mut Vec<u8> {
    use solana_message::VersionedMessage::*;
    match &mut t.message {
        Legacy(m) => &mut m.instructions[at].data,
        V0(m) => &mut m.instructions[at].data,
        V1(m) => &mut m.instructions[at].data,
    }
}

#[test]
fn new_validators_sign_from_the_next_block_on() {
    let keys: Vec<Keypair> = (1..=5).map(|n| Keypair::new_from_array([n; 32])).collect();
    let genesis = Genesis { name: "x".into(), created_ms: 1, validators: keys[..4].iter().map(|k| k.pubkey().to_string()).collect(), issued_to: String::new(), issued_lamports: 0 };
    let id = genesis.chain_id();
    let made = |height: u64, prev_hash, next: Option<&[Keypair]>, by: &[Keypair]| {
        let next_validators = next.map(|n| n.iter().map(|k| k.pubkey().to_bytes()).collect());
        let block = Block { height, prev_hash, timestamp_ms: 0, proposer: [0; 32], state_hash: [0; 32], note_root: [0; 32], next_validators, txs: vec![], outcomes: vec![], signature: vec![] };
        // What a vote is made of, written down once more.
        let mut vote = blake3::Hasher::new_derive_key("quietbuck v0.2 consensus vote");
        vote.update(&id).update(&[1]).update(&height.to_le_bytes()).update(&0u32.to_le_bytes()).update(&[1]).update(&block.hash());
        let vote = vote.finalize();
        let signatures = by.iter().enumerate().map(|(i, k)| (i as u8, k.sign_message(vote.as_bytes()).as_ref().to_vec())).collect();
        Finalized { commit: Commit { height, round: 0, block: block.hash(), signatures }, block }
    };
    let mut chain = Chain::new(&genesis).unwrap();
    let twice = [keys[0].insecure_clone(), keys[0].insecure_clone()];
    assert!(why(chain.accept(&made(1, id, Some(&twice), &keys[..3]))).contains("cannot be such a set"));
    let first = made(1, id, Some(&keys[1..]), &keys[..3]);
    assert_eq!(chain.accept(&first).unwrap(), 3);
    let hash = first.block.hash();
    assert!(why(chain.accept(&made(2, hash, None, &keys[..4]))).contains("does not hold"));
    assert_eq!(chain.accept(&made(2, hash, None, &keys[1..])).unwrap(), 4);
}

#[test]
fn a_damaged_receipt_or_key_is_told_from_something_else() {
    let (about, ..) = recorded();
    for good in [&about["receipt"], &about["wallets"][0]["full"], &about["wallets"][1]["incoming"]] {
        let good = good.as_str().unwrap();
        assert!(Key::read(&format!(" {}\n {}\n", &good[..40], &good[40..])).is_ok(), "sent with a break in it");
        assert!(why(Key::read(&good[..good.len() - 1])).contains("incomplete"));
    }
    for other in ["", "hello", "qb1c0sfv5480rngnp9erjhzsxxcwrh4gmtplm9j5sep7l3etm8cw7x0ym33sfsqr8x3natjq259nhj"] {
        assert!(why(Key::read(other)).contains("neither a receipt"));
    }
}
